//! The XBAR load. Every shader unit reads and writes random data in the L2 cache at full speed, and every block is
//! checked. The GPU code is gpu/xbar.cu.

use super::{emit, stop_requested, Fatal, Reason};
use crate::nv::cuda::{self, kernel_args, Gpu};
use serde_json::json;
use std::time::Instant;

const GPU_CODE: &[u8] = include_bytes!("../../gpu/xbar.fatbin");

// No extra maths, a write on every second step, and a steady load.
const EXTRA_MATHS: i32 = 0;
const WRITE_EVERY: i32 = 2;
/// One piece of GPU work. Windows resets the driver after 2 seconds, so stay far below that.
const SLICE_NS: u64 = 20_000_000;
/// The data is rewritten this often, and at once after damage that got stored.
const REFILL_SECS: f64 = 5.0;

const CHUNK_BYTES: usize = 512;
/// The kernel runs 1024 threads on each shader unit, in groups of 32 that each write to chunks of their own.
const THREAD_GROUPS: usize = 32;
/// The buffer that is read is never smaller than this.
const LEAST_READ: usize = 512 << 10;
const BLOCKS_PER_CHUNK: u32 = 32;
const LOG_SLOTS: usize = 65536; // LOGN in xbar.cu
const SHARED_BYTES: u32 = 60 * 1024; // this much shared memory per kernel block means one block per shader unit
/// How long the kernel runs to find out how the card numbers its shader units. Long enough for all blocks to be on
/// the card at the same time, each on its own shader unit.
const NUMBERING_NS: u64 = 50_000_000;
/// Shader unit numbers from this one up are treated as invalid. No card comes near it.
const MOST_NUMBERS: u32 = 2048;
/// The load gives up when more than `MOST_NOT_COUNTED` of this many launches in a row aren't counted.
const LAUNCHES_LOOKED_AT: u32 = 1000;
const MOST_NOT_COUNTED: u32 = 500;
const MAX_DETAILS: usize = 20;

/// `Err` in xbar.cu.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LogEntry {
    sm: u32,
    kind: u32,
    block: u32,
    got: [u32; 4],
    again: [u32; 4],
    expected: [u32; 4],
}

/// `Out` in xbar.cu.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BlockResult {
    read_bytes: u64,
    written_bytes: u64,
    fma: u64,
    errors: u64,
    clock: u64,
    ns: u64,
    sm: u32,
    pad: u32,
}

pub fn run() -> Result<(), Fatal> {
    let gpu = Gpu::open().map_err(Fatal::no_cuda)?;
    let unavailable = |e: String| Fatal::could_not_start(format!("{} ({e})", gpu.name()));
    let module = gpu.load_module(GPU_CODE).map_err(|e| Fatal::no_code_for(&gpu.name(), gpu.capability(), &e))?;
    let fill = gpu.kernel(module, "fill").map_err(unavailable)?;
    let hunt = gpu.kernel(module, "hunt").map_err(unavailable)?;
    let sm_count = gpu.attribute(cuda::ATTR_SM_COUNT).map_err(unavailable)? as u32;

    let results = gpu.alloc(std::mem::size_of::<BlockResult>() * sm_count as usize).map_err(unavailable)?;
    let log = gpu.alloc(std::mem::size_of::<LogEntry>() * LOG_SLOTS).map_err(unavailable)?;
    let log_count = gpu.alloc(4).map_err(unavailable)?;
    gpu.ck(unsafe { (gpu.api.cuFuncSetAttribute)(hunt.handle, cuda::FUNC_MAX_DYNAMIC_SHARED_BYTES, SHARED_BYTES as i32) }, "cuFuncSetAttribute").map_err(unavailable)?;
    gpu.zero(log_count, 4).map_err(unavailable)?;

    // The kernel uses a shader unit's number as its place in the written buffer, so the buffer is sized for the
    // highest number, not for how many there are. See `numbered_to`.
    let (seen_to, errors_meanwhile) = shader_unit_numbers(&gpu, fill, hunt, results, log, log_count, sm_count)?;
    // `STRESS_XBAR_NUMBERED_TO=84` sizes the buffer as if the numbers went up to 83, as on a card that skips numbers.
    let pretended_to = crate::variables::XBAR_NUMBERED_TO.number::<u32>().unwrap_or(0).min(MOST_NUMBERS);
    let numbered_to = seen_to.max(pretended_to);

    // `STRESS_XBAR_L2_MIB` sizes the buffers for an L2 cache of another size.
    let pretended = crate::variables::XBAR_L2_MIB.number::<usize>().map(|mib| mib << 20);
    let l2_bytes = pretended.unwrap_or_else(|| gpu.attribute(cuda::ATTR_L2_CACHE_BYTES).unwrap_or(0) as usize);
    let (read_bytes, written_bytes) = buffer_sizes(l2_bytes, numbered_to);
    let chunks = (read_bytes / CHUNK_BYTES) as u32; // a power of two, which the kernel relies on
    let written_chunks = (written_bytes / CHUNK_BYTES) as u32;

    let read_buffer = gpu.alloc(read_bytes).map_err(unavailable)?;
    let write_buffer = gpu.alloc(written_bytes).map_err(unavailable)?;

    let numbering = if numbered_to == sm_count { String::new() } else { format!(" numbered up to {}", numbered_to - 1) };
    // Without a size from the driver the buffers are 16 MiB each, which is more than a small cache holds.
    let cache = if l2_bytes == 0 { "L2 cache of unknown size".to_string() } else { format!("L2 cache {} MiB", l2_bytes >> 20) };
    emit(json!({"type": "ready", "info": format!("{sm_count} shader units{numbering}, {} read and {} written, {cache}", mib(read_bytes), mib(written_bytes))}));

    // Kernel arguments are passed by address, so each one is a local variable of exactly the kernel's type.
    let (extra_maths, write_every, slice_ns) = (EXTRA_MATHS, WRITE_EVERY, SLICE_NS);
    let (on_ns, off_ns): (u64, u64) = (1000, 0); // off = 0: no pulsing
    let refill = || -> Result<(), String> {
        for (buffer, chunks) in [(read_buffer, chunks), (write_buffer, written_chunks)] {
            let blocks = chunks * BLOCKS_PER_CHUNK;
            gpu.launch(fill, (4096, 1), (256, 1), 0, std::ptr::null_mut(), &mut kernel_args![buffer, blocks])?;
        }
        gpu.sync()
    };
    let mut block_results = vec![BlockResult::default(); sm_count as usize];
    let mut epoch = 1u32;
    let mut last_refill: Option<Instant> = None;
    // Wrong transfers seen while the shader units were numbered count too. They are in the kernel's log.
    let mut unreported = errors_meanwhile;
    // Launches that aren't counted because two of their blocks handed back one shader unit number, and the wrong
    // transfers that those launches reported.
    let mut not_counted = (0u64, 0u64);
    let mut latest = Latest::default();
    let mut window = Window::default();
    let mut window_start = Instant::now();

    let mut inject = super::inject_fault("xbar");
    let mut last_report: Option<Instant> = None;
    // True if the load gives up because too few of its launches can be counted.
    let mut run = || -> Result<bool, String> {
        while !stop_requested() {
            if last_refill.is_none_or(|t| t.elapsed().as_secs_f64() >= REFILL_SECS) {
                refill()?;
                last_refill = Some(Instant::now());
                if std::mem::take(&mut inject) {
                    // Flip one bit of the data on the card. The check has to find it.
                    let mut word = [0u32];
                    gpu.read(read_buffer + 4096, &mut word).and_then(|_| gpu.write(read_buffer + 4096, &[word[0] ^ 1 << 11]))?;
                }
            }
            gpu.zero(results, std::mem::size_of::<BlockResult>() * sm_count as usize)?;
            let mut args = kernel_args![read_buffer, chunks, write_buffer, written_chunks, slice_ns, on_ns, off_ns, extra_maths, write_every, results, log, log_count, epoch, numbered_to];
            gpu.launch(hunt, (sm_count, 1), (1024, 1), SHARED_BYTES, std::ptr::null_mut(), &mut args)?;
            gpu.sync()?;
            gpu.read(results, &mut block_results)?;
            epoch = epoch.wrapping_add(1);
            for r in &block_results {
                window.read_bytes += r.read_bytes as f64;
                window.written_bytes += r.written_bytes as f64;
            }
            window.kernel_secs += block_results[0].ns as f64 * 1e-9;
            let found: u64 = block_results.iter().map(|r| r.errors).sum();
            let twice = number_handed_back_twice(&block_results);
            if let Some(number) = twice {
                // What this launch found isn't counted. That is noted before the card is asked for anything more, so
                // that the run file has it if the driver fails there.
                if not_counted.0 == 0 {
                    eprintln!("two blocks of one launch handed back shader unit number {number}, so each may have read back what the other wrote: such a launch isn't counted");
                }
                not_counted = (not_counted.0 + 1, not_counted.1 + found);
                // Its entries are the last in the kernel's log, after those of earlier launches that aren't reported
                // yet, so the log is cut back to those.
                if found > 0 {
                    gpu.write(log_count, &[unreported as u32])?;
                }
            } else {
                unreported += found;
            }
            if latest.too_few_counted(twice.is_none()) {
                return Ok(true);
            }

            // Report at once, but at most once a second: an unstable card can have errors in every launch.
            if unreported > 0 && last_report.is_none_or(|t| t.elapsed().as_secs_f64() >= 1.0) {
                last_report = Some(Instant::now());
                if report_errors(&gpu, log, log_count, std::mem::take(&mut unreported))? {
                    last_refill = None; // so that the same damage isn't found and counted every second
                }
            }
            let wall = window_start.elapsed().as_secs_f64();
            if wall >= 1.0 {
                let secs = window.kernel_secs.max(1e-9);
                emit(json!({"type": "progress", "speed": window.read_bytes / secs / 1e9, "write_gbs": window.written_bytes / secs / 1e9,
                    "busy": window.kernel_secs / wall}));
                window = Window::default();
                window_start = Instant::now();
            }
        }
        Ok(false)
    };
    let ended = run();
    // Report what was seen since the last report, however the load ends. Wrong transfers often come just before a
    // driver error, and say more about the cause.
    if unreported > 0 {
        let _ = report_errors(&gpu, log, log_count, unreported);
    }
    // What a load prints beside its messages goes into the run file, with the load's end.
    if not_counted.0 > 0 {
        eprintln!("launches not counted because two blocks handed back one shader unit number: {}, with {} wrong transfers", not_counted.0, not_counted.1);
    }
    match ended {
        Ok(false) => Ok(()),
        // A pass of such a load would say nothing about the card, so it is left out for the rest of the run.
        Ok(true) => Err(Fatal::unavailable(Reason::CouldNotCheck, format!("more than {MOST_NOT_COUNTED} of {LAUNCHES_LOOKED_AT} launches in a row weren't counted, because two of their blocks handed back one shader unit number"))),
        Err(e) => Err(Fatal::driver(e)),
    }
}

/// How many of the latest launches weren't counted. The launches are looked at in groups of `LAUNCHES_LOOKED_AT`.
#[derive(Default)]
struct Latest {
    launches: u32,
    not_counted: u32,
}

impl Latest {
    /// Takes one more launch. True once more than `MOST_NOT_COUNTED` of a group weren't counted: the load then
    /// checks less than half of what it does. A few such launches now and then never add up to that.
    fn too_few_counted(&mut self, counted: bool) -> bool {
        self.launches += 1;
        self.not_counted += u32::from(!counted);
        if self.not_counted > MOST_NOT_COUNTED {
            return true;
        }
        if self.launches == LAUNCHES_LOOKED_AT {
            *self = Latest::default();
        }
        false
    }
}

/// Runs the kernel once, reading only. Returns one more than the highest number that the card has for a shader unit,
/// and how many wrong transfers were seen meanwhile.
///
/// The kernel places what a block writes by the number of its shader unit (`%smid`). NVIDIA's PTX reference says that
/// these numbers are "not guaranteed to be contiguous". A card with 68 shader units may have one numbered 80, and a
/// buffer sized for 68 would be written past its end.
///
/// Here the kernel reads one chunk and writes nothing (`write_every` 0), so nothing depends on the numbers yet.
fn shader_unit_numbers(gpu: &Gpu, fill: cuda::Kernel, hunt: cuda::Kernel, results: cuda::DevPtr, log: cuda::DevPtr, log_count: cuda::DevPtr, sm_count: u32) -> Result<(u32, u64), Fatal> {
    let could_not = |e: String| Fatal::could_not_start(format!("{} ({e})", gpu.name()));
    let failed = |e: String| Fatal::first_work(format!("{} ({e})", gpu.name()));
    let chunk = gpu.alloc(CHUNK_BYTES).map_err(could_not)?;
    let (one_chunk, blocks, no_maths, no_writes, ns, epoch) = (1u32, BLOCKS_PER_CHUNK, 0i32, 0i32, NUMBERING_NS, 0u32);
    let (on_ns, off_ns): (u64, u64) = (1000, 0);
    gpu.launch(fill, (1, 1), (BLOCKS_PER_CHUNK, 1), 0, std::ptr::null_mut(), &mut kernel_args![chunk, blocks]).map_err(failed)?;
    let mut block_results = vec![BlockResult::default(); sm_count as usize];
    let (mut errors, mut why) = (0u64, String::new());
    // Up to three tries, in case the blocks weren't all on the card at the same time.
    for _ in 0..3 {
        gpu.zero(results, std::mem::size_of::<BlockResult>() * sm_count as usize).map_err(failed)?;
        let mut args = kernel_args![chunk, one_chunk, chunk, one_chunk, ns, on_ns, off_ns, no_maths, no_writes, results, log, log_count, epoch, sm_count];
        gpu.launch(hunt, (sm_count, 1), (1024, 1), SHARED_BYTES, std::ptr::null_mut(), &mut args).map_err(failed)?;
        gpu.sync().map_err(failed)?;
        gpu.read(results, &mut block_results).map_err(failed)?;
        errors += block_results.iter().map(|r| r.errors).sum::<u64>();
        match numbered_to(&block_results.iter().map(|r| r.sm).collect::<Vec<_>>()) {
            Ok(to) => return Ok((to, errors)),
            Err(e) => why = e,
        }
    }
    Err(Fatal::unavailable(Reason::CardNotSupported, format!("{}: {why}", gpu.name())))
}

/// One more than the highest shader unit number. `numbers` has one entry for each of the kernel's blocks. An error if
/// two blocks ran on the same shader unit: then another one wasn't seen, and its number isn't known.
fn numbered_to(numbers: &[u32]) -> Result<u32, String> {
    let mut different = numbers.to_vec();
    different.sort_unstable();
    different.dedup();
    let highest = *different.last().ok_or("the card has no shader units")?;
    if different.len() < numbers.len() {
        return Err(format!("the XBAR load's {} blocks ran on {} shader units, and it needs one for each", numbers.len(), different.len()));
    }
    if highest >= MOST_NUMBERS {
        return Err(format!("a shader unit is numbered {highest}, and the XBAR load takes numbers below {MOST_NUMBERS}"));
    }
    Ok(highest + 1)
}

/// A shader unit number that two of a launch's blocks handed back, if there is one.
///
/// A block's places in the written buffer follow from the number that it reads when it starts, and what it writes
/// there changes with every pass. Two blocks with one number write to the same places, and each reads back the
/// other's data, which the kernel reports as wrong transfers though the card made none. A shader unit has room for
/// one block, so this happens only when a block is moved to another unit while the launch runs. NVIDIA's PTX
/// reference allows for that: the number "may change during execution, e.g. due to rescheduling of threads following
/// preemption".
fn number_handed_back_twice(results: &[BlockResult]) -> Option<u32> {
    let mut numbers: Vec<u32> = results.iter().map(|r| r.sm).collect();
    numbers.sort_unstable();
    numbers.windows(2).find(|pair| pair[0] == pair[1]).map(|pair| pair[0])
}

/// Bytes of the buffer that is read, a power of two, and of the one that is written.
///
/// Both are 16 MiB if they fit in three quarters of the L2 cache, and smaller if not: data that doesn't fit would
/// test the memory and not the path to the cache. `l2_bytes` is 0 if the driver doesn't give the size. Both are 16
/// MiB then, too.
///
/// Each of the `THREAD_GROUPS` groups of a shader unit has its own chunks (places) in the written buffer, found by
/// the shader unit's number. So `numbered_to` is one more than the highest number, which can be more than the number
/// of shader units. A group writes to its places in turn. With only one it would write to the same part of the cache
/// for the whole test, so it gets two or three where they fit, as with the 2 to 6 MiB of the RTX 30 cards. With less
/// than one the last groups would write past the buffer's end, and the load would report errors that never happened.
fn buffer_sizes(l2_bytes: usize, numbered_to: u32) -> (usize, usize) {
    let a_place_each = numbered_to as usize * THREAD_GROUPS * CHUNK_BYTES;
    let fit = |read: usize, written: usize| l2_bytes == 0 || read + written <= l2_bytes / 4 * 3;
    let mut most = 16 << 20;
    while !fit(most, most) && most > LEAST_READ {
        most /= 2;
    }
    for fewest_places in [2, 1] {
        let mut read = most;
        while read >= LEAST_READ {
            for places in [3, fewest_places] {
                let written = read.max(places * a_place_each);
                if fit(read, written) {
                    return (read, written);
                }
            }
            read /= 2;
        }
    }
    (LEAST_READ, a_place_each)
}

/// A size in MiB, with one decimal where it isn't a whole number.
fn mib(bytes: usize) -> String {
    let mib = bytes as f64 / (1 << 20) as f64;
    if mib.fract() == 0.0 { format!("{mib:.0} MiB") } else { format!("{mib:.1} MiB") }
}

/// What happened since the last progress message.
#[derive(Default)]
struct Window {
    read_bytes: f64,
    written_bytes: f64,
    kernel_secs: f64,
}

/// Reads the kernel's error log, prints an `error` message, and empties the log. If the log can't be read any more,
/// the wrong transfers are reported without details. Returns whether any of the damage got stored.
///
/// `count` is how many wrong transfers are reported, and the log has that many entries. It has more only if the
/// driver failed when the log was cut back after a launch that isn't counted. Those are that launch's, and come last,
/// so the first `count` are looked at.
fn report_errors(gpu: &Gpu, log: cuda::DevPtr, log_count: cuda::DevPtr, count: u64) -> Result<bool, String> {
    let entries = || -> Result<Vec<LogEntry>, String> {
        let mut logged = [0u32];
        gpu.read(log_count, &mut logged)?;
        let mut entries = vec![LogEntry::default(); (logged[0] as usize).min(LOG_SLOTS).min(count as usize)];
        gpu.read(log, &mut entries)?;
        gpu.zero(log_count, 4)?;
        Ok(entries)
    };
    let (entries, failed) = match entries() {
        Ok(entries) => (entries, None),
        Err(e) => (Vec::new(), Some(e)),
    };

    let details: Vec<_> = entries.iter().take(MAX_DETAILS).map(|e| {
        // Bit position within the 256-bit sector: two 128-bit blocks, four words each.
        let mut bits = Vec::new();
        for word in 0..4 {
            for bit in 0..32 {
                if (e.got[word] ^ e.expected[word]) >> bit & 1 == 1 {
                    bits.push((e.block & 1) * 128 + word as u32 * 32 + bit);
                }
            }
        }
        json!({"sm": e.sm, "op": if e.kind == 0 { "read" } else { "write" }, "block": e.block, "bits": bits,
            // Reading the same place again shows whether the damage is stored or was a transfer error.
            "second_read": if e.again == e.expected { "correct" } else { "wrong" }})
    }).collect();
    let single_bit = entries.iter().filter(|e| (0..4).map(|w| (e.got[w] ^ e.expected[w]).count_ones()).sum::<u32>() == 1).count();
    let reread_ok = entries.iter().filter(|e| e.again == e.expected).count();
    let what = format!("{count} wrong transfers between the shader units and the L2 cache. Of the {} looked at, {single_bit} had a single flipped bit and {reread_ok} were correct when read again.", entries.len());
    emit(json!({"type": "error", "count": count, "what": what, "details": details}));
    failed.map_or(Ok(reread_ok < entries.len()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: usize = 1 << 10;
    const MIB: usize = 1 << 20;

    /// Shader units and L2 cache in MiB.
    const CARDS: [(&str, u32, usize); 4] = [("RTX 5080", 84, 64), ("RTX 3080", 68, 5), ("RTX 3090", 82, 6), ("RTX 4090", 128, 72)];

    #[test]
    fn every_group_of_threads_has_a_chunk_of_its_own_to_write() {
        for (card, shader_units, l2_mib) in CARDS {
            let (read, written) = buffer_sizes(l2_mib * MIB, shader_units);
            assert!(read.is_power_of_two(), "{card}: {read}");
            assert!(written / CHUNK_BYTES >= shader_units as usize * THREAD_GROUPS, "{card}: {} chunks for {} groups", written / CHUNK_BYTES, shader_units as usize * THREAD_GROUPS);
        }
        // Any combination, not only the cards above.
        for shader_units in 1..=2048 {
            for l2_mib in [0, 1, 2, 3, 5, 8, 24, 48, 96, 512] {
                let (read, written) = buffer_sizes(l2_mib * MIB, shader_units);
                assert!(read.is_power_of_two() && read >= LEAST_READ && written % CHUNK_BYTES == 0 && written / CHUNK_BYTES >= shader_units as usize * THREAD_GROUPS, "{shader_units} shader units, {l2_mib} MiB: {read}, {written}");
            }
        }
    }

    #[test]
    fn a_small_cache_has_room_for_both_buffers_and_every_group_has_places_to_go_round() {
        // Shader units and L2 cache of the RTX 30 cards: 3050 with 6 and 8 GB, 3060 with 8 and 12, 3060 Ti, 3070,
        // 3080 with 10 and 12, 3090, and laptops with a 3050 and a 3060.
        for (shader_units, l2_mib) in [(18, 2), (20, 2), (28, 2), (28, 3), (38, 4), (46, 4), (68, 5), (70, 6), (82, 6), (16, 2), (30, 3)] {
            let (read, written) = buffer_sizes(l2_mib * MIB, shader_units);
            let places = written / (shader_units as usize * THREAD_GROUPS * CHUNK_BYTES);
            assert!(read.is_power_of_two() && read >= LEAST_READ && places >= 2 && read + written <= l2_mib * MIB / 4 * 3, "{shader_units} shader units, {l2_mib} MiB: {read} read, {written} written, {places} places");
        }
    }

    #[test]
    fn the_buffer_is_sized_for_the_highest_number_of_a_shader_unit() {
        // 84 shader units numbered 0 to 83, in any order.
        let dense: Vec<u32> = (0..84).rev().collect();
        assert_eq!(numbered_to(&dense), Ok(84));
        // A card that skips numbers: 68 shader units, the last of them numbered 81.
        let sparse: Vec<u32> = (0..68).map(|unit| if unit < 54 { unit } else { unit + 14 }).collect();
        assert_eq!(numbered_to(&sparse), Ok(82));
        // With the cache of an RTX 3080, a buffer sized for 68 gives the last groups one place, and one sized for 82
        // gives them two.
        let places = |numbered_to: u32| buffer_sizes(5 * MIB, numbered_to).1 / CHUNK_BYTES / (82 * THREAD_GROUPS);
        assert_eq!((places(68), places(82)), (1, 2));
        // Two blocks on one shader unit: another one wasn't seen, so the highest number isn't known.
        assert!(numbered_to(&[0, 1, 1, 3]).is_err_and(|why| why.contains("4 blocks ran on 3 shader units")));
        // Invalid numbers.
        assert!(numbered_to(&[0, 1, 4_000_000]).is_err() && numbered_to(&[]).is_err());
        assert_eq!(numbered_to(&[0, MOST_NUMBERS - 1]), Ok(MOST_NUMBERS));
    }

    #[test]
    fn the_kernels_source_has_what_the_load_takes_from_it() {
        // The load and the kernel agree on the size of the log, on two structures, on the kernels' arguments and on
        // how a block's threads share the written buffer. Each is written down on both sides, so a change to one of
        // them in `gpu/xbar.cu` has to be made in the load as well, and here.
        let source = include_str!("../../gpu/xbar.cu");
        let has = |text: &str| assert!(source.contains(text), "gpu/xbar.cu doesn't have `{text}`");
        let log_size = format!("#define LOGN {LOG_SLOTS}");
        assert!(source.lines().any(|line| line.trim_end() == log_size), "gpu/xbar.cu doesn't have the line `{log_size}`");

        has("struct Err{uint32_t sm,kind,blk; uint32_t got[4],again[4],exp[4];};");
        use std::mem::{offset_of, size_of};
        assert_eq!([offset_of!(LogEntry, sm), offset_of!(LogEntry, kind), offset_of!(LogEntry, block), offset_of!(LogEntry, got), offset_of!(LogEntry, again), offset_of!(LogEntry, expected), size_of::<LogEntry>()],
            [0, 4, 8, 12, 28, 44, 60]);
        has("struct Out{uint64_t rd,wr,fma,errs,clk,ns; uint32_t sm,pad;};");
        assert_eq!([offset_of!(BlockResult, read_bytes), offset_of!(BlockResult, written_bytes), offset_of!(BlockResult, fma), offset_of!(BlockResult, errors), offset_of!(BlockResult, clock), offset_of!(BlockResult, ns),
            offset_of!(BlockResult, sm), offset_of!(BlockResult, pad), size_of::<BlockResult>()], [0, 8, 16, 24, 32, 40, 48, 52, 56]);

        // The arguments, in the order in which `run` and `shader_unit_numbers` pass them.
        has("void fill(uint4*b,uint32_t n){");
        has("void hunt(const uint4*buf,uint32_t nch,uint4*wb,uint32_t wch,uint64_t ns,uint64_t on,uint64_t off,int fq,int wn,Out*out,Err*log,uint32_t*nlog,uint32_t epoch,uint32_t nsm){");

        // A block's threads are groups of 32. Each group has chunks of its own, and each of its threads one block of
        // every chunk.
        has(&format!("const int t=threadIdx.x,lane=t&{};", BLOCKS_PER_CHUNK - 1));
        has(&format!("me=sm*{THREAD_GROUPS}+(t>>5),owners=nsm*{THREAD_GROUPS},slots=wch/owners,"));
        has(&format!("&m)*{BLOCKS_PER_CHUNK}+lane;"));
        has(&format!("lastw=(me+wi*owners)*{BLOCKS_PER_CHUNK}+lane;"));
        assert_eq!(CHUNK_BYTES, BLOCKS_PER_CHUNK as usize * size_of::<[u32; 4]>());
    }

    #[test]
    fn a_number_that_two_blocks_of_a_launch_hand_back_is_seen() {
        let launch = |numbers: &[u32]| numbers.iter().map(|sm| BlockResult { sm: *sm, ..Default::default() }).collect::<Vec<_>>();
        assert_eq!(number_handed_back_twice(&launch(&[3, 0, 83, 1, 2])), None);
        assert_eq!(number_handed_back_twice(&launch(&[3, 0, 83, 3, 2])), Some(3));
        assert_eq!(number_handed_back_twice(&launch(&[])), None);
    }

    #[test]
    fn the_load_gives_up_when_more_than_half_of_its_launches_are_not_counted() {
        // Every second launch, for as long as it likes: half are counted, and the load goes on.
        let mut latest = Latest::default();
        assert!((0..10 * LAUNCHES_LOOKED_AT).all(|launch| !latest.too_few_counted(launch % 2 == 0)));
        // One in a hundred never adds up over the groups.
        let mut latest = Latest::default();
        assert!((0..1000 * LAUNCHES_LOOKED_AT).all(|launch| !latest.too_few_counted(launch % 100 != 0)));
        // Every launch from some point on: it gives up at the first launch that makes it more than half of a group.
        let mut latest = Latest::default();
        assert!((0..300).all(|_| !latest.too_few_counted(true)));
        let gave_up_at = (1..).find(|_| latest.too_few_counted(false));
        assert_eq!(gave_up_at, Some(MOST_NOT_COUNTED + 1));
        // If that point is late in a group, the group after it is the one.
        let mut latest = Latest::default();
        assert!((0..700).all(|_| !latest.too_few_counted(true)));
        let gave_up_at = (1..).find(|_| latest.too_few_counted(false));
        assert_eq!(gave_up_at, Some(300 + MOST_NOT_COUNTED + 1));
    }

    #[test]
    fn the_buffers_are_16_mib_where_the_cache_has_room_and_smaller_where_it_has_not() {
        // Caches with room for 32 MiB in three quarters of their size.
        assert_eq!(buffer_sizes(44 * MIB, 60), (16 * MIB, 16 * MIB));
        assert_eq!(buffer_sizes(72 * MIB, 128), (16 * MIB, 16 * MIB));
        // The driver doesn't give the size.
        assert_eq!(buffer_sizes(0, 84), (16 * MIB, 16 * MIB));
        // Smaller caches: halved until both buffers fit in three quarters.
        assert_eq!(buffer_sizes(36 * MIB, 46), (8 * MIB, 8 * MIB));
        assert_eq!(buffer_sizes(24 * MIB, 24), (8 * MIB, 8 * MIB));
        // The RTX 30 cards: two or three places for every group.
        assert_eq!(buffer_sizes(6 * MIB, 82), (MIB, 2 * 82 * 16 * KIB));
        assert_eq!(buffer_sizes(5 * MIB, 68), (MIB, 2 * 68 * 16 * KIB));
        assert_eq!(buffer_sizes(2 * MIB, 20), (MIB / 2, 3 * 20 * 16 * KIB));
        // One place where two don't fit, and never less than one.
        assert_eq!(buffer_sizes(5 * MIB, 150), (MIB, 150 * 16 * KIB));
        assert_eq!(buffer_sizes(MIB, 150), (MIB / 2, 150 * 16 * KIB));
        assert_eq!((mib(16 * MIB), mib(MIB / 2), mib(2 * 68 * 16 * KIB)), ("16 MiB".to_string(), "0.5 MiB".to_string(), "2.1 MiB".to_string()));
    }
}
