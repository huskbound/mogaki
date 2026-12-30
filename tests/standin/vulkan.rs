//! The Vulkan part of the stand-in, as far as the SYS load uses it: one NVIDIA card with a single queue that can only
//! copy. The card's memory is the PC's. A list of copies is carried out when it is submitted, by the thread that
//! submits it.
//!
//! In `STANDIN`, with `s` in seconds from the start of the load:
//!
//! - `flip@s`: a bit flips in the data that the next copy within the card has written.
//! - `lost-piece@s`: 64 KiB of one copy within the card aren't written.
//! - `lost-copy@s`: one copy within the card isn't done.
//! - `lost-list@s`: a whole list of copies within the card isn't done, but is reported as done.
//! - `no-copies`: no list of copies within the card is done. Copies to the card and back are.
//! - `wait-answers=n@s`: the driver's answer when it is asked whether the copies are done, as a positive number
//!   (4 for the lost card, -4).
//! - `memory-answers=n`: its answer when memory is allocated, in the same way.
//! - `cards-answer=n`: its answer when it is asked for its cards, in the same way (3 for "initialization failed", -3).
//! - `list-incomplete`, `list-incomplete=n`: the list of cards answers "incomplete" every time it is asked for, or the
//!   first n times.
//! - `count-incomplete`: the question of how many cards there are answers "incomplete".
//! - `another-card`: a card of another maker is first in the list.
//! - `no-nvidia-card`: the NVIDIA card isn't in the list.
//! - `pc-memory-gone@s`: from then on the PC refuses the load every request for 1 MiB of memory or more. For this
//!   the program is started with this library in `LD_PRELOAD`, so that its requests come here (`malloc`, `calloc` and
//!   `realloc`).

use super::{began, happens, setting};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

type Handle = *mut c_void;

/// The start of every structure: which one it is, and a pointer to one that extends it.
#[repr(C)]
struct Head {
    kind: i32,
    next: *const c_void,
}
#[repr(C)]
struct MemoryNeeds {
    size: u64,
    alignment: u64,
    types: u32,
}
#[repr(C)]
struct Allocate {
    head: Head,
    size: u64,
    memory_type: u32,
}
#[repr(C)]
struct NewBuffer {
    head: Head,
    flags: u32,
    size: u64,
}
#[repr(C)]
struct NewImage {
    head: Head,
    flags: u32,
    dimensions: i32,
    format: i32,
    extent: [u32; 3],
}
#[repr(C)]
struct NewLists {
    head: Head,
    pool: u64,
    level: i32,
    count: u32,
}
#[repr(C)]
struct Submit {
    head: Head,
    waits: u32,
    wait_for: *const u64,
    stages: *const u32,
    lists: u32,
    list: *const *mut List,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Region {
    from: u64,
    to: u64,
    size: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct ImageRegion {
    at: u64,
    row_length: u32,
    height: u32,
    layers: [u32; 4],
    offset: [i32; 3],
    extent: [u32; 3],
}

struct Memory {
    bytes: *mut u8,
    /// Memory that the CPU can read and write, not the card's.
    host: bool,
}
/// A buffer, or an image with 4 bytes per pixel, row after row.
struct Place {
    size: u64,
    row: u64,
    memory: *const Memory,
}
/// One recorded copy, with its regions as byte offsets in both.
struct Copy {
    from: *const Place,
    to: *const Place,
    regions: Vec<Region>,
}
#[derive(Default)]
struct List {
    copies: Vec<Copy>,
}

const PIECE: u64 = 64 << 10;

unsafe fn work_off(list: &List) {
    let on_card = |place: *const Place| !(*(*place).memory).host;
    // The lists that bring data to the card and back use the PC's memory.
    let within = list.copies.iter().all(|copy| on_card(copy.from) && on_card(copy.to));
    if within && (began("no-copies") || happens("lost-list").is_some()) {
        return;
    }
    for copy in &list.copies {
        let mut regions = copy.regions.clone();
        if within && happens("lost-copy").is_some() {
            continue;
        }
        let largest = (0..regions.len()).max_by_key(|&n| regions[n].size).unwrap();
        if within && happens("lost-piece").is_some() {
            // Leaves out the second piece of the largest region. What is before and after it is written.
            let Region { from, to, size } = regions[largest];
            regions[largest].size = PIECE;
            regions.push(Region { from: from + 2 * PIECE, to: to + 2 * PIECE, size: size - 2 * PIECE });
        }
        for region in &regions {
            assert!(region.from + region.size <= (*copy.from).size && region.to + region.size <= (*copy.to).size, "a copy goes past its end");
            std::ptr::copy_nonoverlapping((*(*copy.from).memory).bytes.add(region.from as usize), (*(*copy.to).memory).bytes.add(region.to as usize), region.size as usize);
        }
        if within && happens("flip").is_some() {
            *(*(*copy.to).memory).bytes.add(regions[largest].to as usize + 4003) ^= 0x80;
        }
    }
}

unsafe extern "C" fn create_instance(_: *const c_void, _: *const c_void, instance: *mut Handle) -> i32 {
    *instance = 0x10 as Handle;
    0
}
const NVIDIA_CARD: usize = 0x20;
const OTHER_CARD: usize = 0x21;
const INCOMPLETE: i32 = 5;
/// How many times the list of cards was asked for.
static LISTS: AtomicU32 = AtomicU32::new(0);

/// Answers both questions: how many cards there are (`cards` is null), and which, with room for `count` of them.
unsafe extern "C" fn cards(_: Handle, count: *mut u32, cards: *mut Handle) -> i32 {
    if let Some(answer) = setting("cards-answer") {
        return -(answer as i32);
    }
    let list: Vec<usize> = [(OTHER_CARD, began("another-card")), (NVIDIA_CARD, !began("no-nvidia-card"))].into_iter().filter(|(_, there)| *there).map(|(card, _)| card).collect();
    if cards.is_null() {
        *count = list.len() as u32;
        return if began("count-incomplete") { INCOMPLETE } else { 0 };
    }
    let fit = list.len().min(*count as usize);
    (0..fit).for_each(|n| *cards.add(n) = list[n] as Handle);
    *count = fit as u32;
    let asked = LISTS.fetch_add(1, SeqCst) + 1;
    let cut_short = began("list-incomplete") && setting("list-incomplete").is_none_or(|times| asked <= times);
    if cut_short || fit < list.len() { INCOMPLETE } else { 0 }
}
unsafe extern "C" fn card_properties(card: Handle, out: *mut u8) {
    let other = card as usize == OTHER_CARD;
    out.write_bytes(0, 824);
    (out as *mut u32).add(2).write(if other { 0x1002 } else { 0x10de }); // the maker
    super::text(out.add(20) as *mut c_char, 256, if other { c"Stand-in card of another maker" } else { c"Stand-in card" });
}
unsafe extern "C" fn queue_families(_: Handle, count: *mut u32, out: *mut [u32; 6]) {
    *count = 1;
    if !out.is_null() {
        *out = [4, 1, 0, 1, 1, 1]; // it can copy, and there is one
    }
}
/// Two kinds of memory: the card's, and the PC's, which both can use.
unsafe extern "C" fn memory_properties(_: Handle, out: *mut u32) {
    out.write_bytes(0, 130);
    [2, 1, 0, 2 | 4 | 8, 1].iter().enumerate().for_each(|(at, word)| *out.add(at) = *word);
    *out.add(65) = 2;
}
unsafe extern "C" fn create_device(_: Handle, _: *const c_void, _: *const c_void, device: *mut Handle) -> i32 {
    *device = 0x30 as Handle;
    0
}
unsafe extern "C" fn device_queue(_: Handle, _: u32, _: u32, queue: *mut Handle) {
    *queue = 0x40 as Handle;
}
unsafe extern "C" fn create_buffer(_: Handle, info: *const NewBuffer, _: *const c_void, buffer: *mut *mut Place) -> i32 {
    *buffer = Box::into_raw(Box::new(Place { size: (*info).size, row: 0, memory: std::ptr::null() }));
    0
}
unsafe extern "C" fn create_image(_: Handle, info: *const NewImage, _: *const c_void, image: *mut *mut Place) -> i32 {
    let [width, height, _] = (*info).extent.map(u64::from);
    *image = Box::into_raw(Box::new(Place { size: width * height * 4, row: width * 4, memory: std::ptr::null() }));
    0
}
unsafe extern "C" fn needs(_: Handle, place: *const Place, out: *mut MemoryNeeds) {
    *out = MemoryNeeds { size: (*place).size, alignment: 256, types: 3 };
}
unsafe extern "C" fn allocate(_: Handle, info: *const Allocate, _: *const c_void, memory: *mut *mut Memory) -> i32 {
    if let Some(answer) = happens("memory-answers") {
        return -(answer as i32);
    }
    let bytes = std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align((*info).size as usize, 4096).unwrap());
    *memory = Box::into_raw(Box::new(Memory { bytes, host: (*info).memory_type == 1 }));
    0
}
unsafe extern "C" fn bind(_: Handle, place: *mut Place, memory: *const Memory, _: u64) -> i32 {
    (*place).memory = memory;
    0
}
unsafe extern "C" fn map(_: Handle, memory: *const Memory, _: u64, _: u64, _: u32, out: *mut *mut u8) -> i32 {
    *out = (*memory).bytes;
    0
}
/// A command pool or a fence: neither has to hold anything.
unsafe extern "C" fn create_nothing(_: Handle, _: *const c_void, _: *const c_void, out: *mut u64) -> i32 {
    *out = 0x50;
    0
}
unsafe extern "C" fn lists(_: Handle, info: *const NewLists, out: *mut *mut List) -> i32 {
    (0..(*info).count as usize).for_each(|n| *out.add(n) = Box::into_raw(Box::default()));
    0
}
unsafe extern "C" fn begin(list: *mut List, _: *const c_void) -> i32 {
    (*list).copies.clear();
    0
}
unsafe extern "C" fn end(_: *mut List) -> i32 {
    0
}
unsafe extern "C" fn barrier() {}
unsafe extern "C" fn copy_buffer(list: *mut List, from: *const Place, to: *const Place, count: u32, regions: *const Region) {
    (*list).copies.push(Copy { from, to, regions: std::slice::from_raw_parts(regions, count as usize).to_vec() });
}
/// For a region of whole rows: where it begins in the image and in the buffer, and its size in bytes.
unsafe fn rows(image: *const Place, region: &ImageRegion) -> (u64, u64, u64) {
    let row = (*image).row;
    assert!(region.offset[0] == 0 && region.extent[0] as u64 * 4 == row && region.row_length == 0, "the stand-in copies whole rows");
    (region.offset[1] as u64 * row, region.at, region.extent[1] as u64 * row)
}
unsafe extern "C" fn copy_to_image(list: *mut List, from: *const Place, to: *const Place, _: i32, count: u32, regions: *const ImageRegion) {
    let regions = std::slice::from_raw_parts(regions, count as usize).iter().map(|region| rows(to, region)).map(|(image, buffer, size)| Region { from: buffer, to: image, size }).collect();
    (*list).copies.push(Copy { from, to, regions });
}
unsafe extern "C" fn copy_from_image(list: *mut List, from: *const Place, _: i32, to: *const Place, count: u32, regions: *const ImageRegion) {
    let regions = std::slice::from_raw_parts(regions, count as usize).iter().map(|region| rows(from, region)).map(|(image, buffer, size)| Region { from: image, to: buffer, size }).collect();
    (*list).copies.push(Copy { from, to, regions });
}
unsafe extern "C" fn submit(_: Handle, count: u32, submits: *const Submit, _: u64) -> i32 {
    for submit in std::slice::from_raw_parts(submits, count as usize) {
        std::slice::from_raw_parts(submit.list, submit.lists as usize).iter().for_each(|list| work_off(&**list));
    }
    0
}
unsafe extern "C" fn wait_for_fences(_: Handle, _: u32, _: *const u64, _: u32, _: u64) -> i32 {
    happens("wait-answers").map_or(0, |answer| -(answer as i32))
}
unsafe extern "C" fn answer_yes() -> i32 {
    0
}

extern "C" {
    fn __libc_malloc(bytes: usize) -> *mut c_void;
    fn __libc_calloc(count: usize, bytes: usize) -> *mut c_void;
    fn __libc_realloc(old: *mut c_void, bytes: usize) -> *mut c_void;
}

/// Whether the PC refuses a request for this much memory: a load's large ones after `pc-memory-gone`.
fn refused(bytes: usize) -> bool {
    bytes >= 1 << 20 && began("pc-memory-gone") && std::env::args().nth(1).is_some_and(|arg| arg == "load")
}

/// The program's requests for the PC's memory, if it was started with this library in `LD_PRELOAD`: for new memory,
/// for memory that is zero, and for more room where it has some. They are handed on to the C library, except for
/// those that are refused. The memory of the stand-in's card isn't among them: it is asked for with an alignment,
/// which the C library takes in another function.
#[no_mangle]
pub unsafe extern "C" fn malloc(bytes: usize) -> *mut c_void {
    if refused(bytes) {
        return std::ptr::null_mut();
    }
    __libc_malloc(bytes)
}
#[no_mangle]
pub unsafe extern "C" fn calloc(count: usize, bytes: usize) -> *mut c_void {
    if refused(count.saturating_mul(bytes)) {
        return std::ptr::null_mut();
    }
    __libc_calloc(count, bytes)
}
#[no_mangle]
pub unsafe extern "C" fn realloc(old: *mut c_void, bytes: usize) -> *mut c_void {
    if refused(bytes) {
        return std::ptr::null_mut();
    }
    __libc_realloc(old, bytes)
}

/// The only function of Vulkan that a program finds by its name. It returns the others.
#[no_mangle]
pub unsafe extern "C" fn vkGetInstanceProcAddr(_: Handle, name: *const c_char) -> *const c_void {
    match CStr::from_ptr(name).to_str().unwrap() {
        "vkGetInstanceProcAddr" | "vkGetDeviceProcAddr" => vkGetInstanceProcAddr as *const c_void,
        "vkCreateInstance" => create_instance as *const c_void,
        "vkEnumeratePhysicalDevices" => cards as *const c_void,
        "vkGetPhysicalDeviceProperties" => card_properties as *const c_void,
        "vkGetPhysicalDeviceQueueFamilyProperties" => queue_families as *const c_void,
        "vkGetPhysicalDeviceMemoryProperties" => memory_properties as *const c_void,
        "vkCreateDevice" => create_device as *const c_void,
        "vkGetDeviceQueue" => device_queue as *const c_void,
        "vkCreateBuffer" => create_buffer as *const c_void,
        "vkCreateImage" => create_image as *const c_void,
        "vkGetBufferMemoryRequirements" | "vkGetImageMemoryRequirements" => needs as *const c_void,
        "vkAllocateMemory" => allocate as *const c_void,
        "vkBindBufferMemory" | "vkBindImageMemory" => bind as *const c_void,
        "vkMapMemory" => map as *const c_void,
        "vkCreateCommandPool" | "vkCreateFence" => create_nothing as *const c_void,
        "vkAllocateCommandBuffers" => lists as *const c_void,
        "vkBeginCommandBuffer" => begin as *const c_void,
        "vkEndCommandBuffer" => end as *const c_void,
        "vkCmdPipelineBarrier" => barrier as *const c_void,
        "vkCmdCopyBuffer" => copy_buffer as *const c_void,
        "vkCmdCopyBufferToImage" => copy_to_image as *const c_void,
        "vkCmdCopyImageToBuffer" => copy_from_image as *const c_void,
        "vkQueueSubmit" => submit as *const c_void,
        "vkWaitForFences" => wait_for_fences as *const c_void,
        "vkResetFences" | "vkDeviceWaitIdle" => answer_yes as *const c_void,
        _ => std::ptr::null(),
    }
}
