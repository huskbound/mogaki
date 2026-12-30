#!/bin/bash
# Builds the Windows program, in Linux or WSL, and puts it in the folder win. From WSL, Windows can run it there:
#   \\wsl.localhost\<distro>\<path to this folder>\win\mogaki.exe
# The program is one file and needs nothing else to run. It has to be redistributed together with the three licence
# files, so the script also makes a zip of all four: win/mogaki-<version>-windows-x64.zip.
#
# Needs cargo-xwin in the version below (cargo install --locked cargo-xwin@0.23.1), llvm-rc (package llvm) for the
# icon, and Python for the licence list and the zip. rust-toolchain.toml brings Rust and its Windows target.
#
#   ./build-win.sh          checks that the licence list is up to date, runs the tests here in the release build, then
#                           builds the program
#   ./build-win.sh tests    builds the tests for Windows, and win/run-tests.cmd to start them there. They use
#                           pretend loads and don't load the card.
cd "$(dirname "$0")" || exit 1
# A pipe fails if any of its commands does, and not only if the last one does.
set -o pipefail
target=x86_64-pc-windows-msvc
# The versions of the Windows SDK and of Microsoft's runtime, which becomes a part of the program. Without them,
# cargo-xwin takes the newest, and reuses whatever an earlier build left in its cache folder. So these versions have a
# cache folder of their own.
xwin=0.23.1
export XWIN_VERSION=17 XWIN_SDK_VERSION=10.0.26100 XWIN_CRT_VERSION=14.44.17.14
export XWIN_CACHE_DIR=${XDG_CACHE_HOME:-$HOME/.cache}/cargo-xwin-$XWIN_SDK_VERSION-$XWIN_CRT_VERSION
# Where the script takes the program and the tests from. Cargo's own settings on this PC can name another folder.
export CARGO_TARGET_DIR=$PWD/target
found=$(cargo xwin --version 2>/dev/null)
if [ "${found##* }" != $xwin ]; then
    echo "This needs cargo-xwin $xwin and found ${found:-none}: cargo install --locked cargo-xwin@$xwin"; exit 1
fi
if [ "$1" = tests ]; then
    # A script left by an earlier build could still report that all tests passed when one can't be built now.
    rm -f win/run-tests.cmd
    tests=$(cargo xwin build --locked --tests --target $target --message-format json-render-diagnostics | grep -o '"executable":"[^"]*/deps/[^"]*"' | cut -d'"' -f4 | sort -u)\
        || { echo "The tests couldn't be built."; exit 1; }
    mkdir -p win
    # The paths of the program and of its files are compiled into the tests. From Windows this is a network folder.
    # pushd gives it a drive letter, and from that drive the paths work.
    #
    # Each group of tests also writes a line for every test into a file (--logfile, which Rust's test runner marks
    # as deprecated): "ok", "failed" or "ignored", then the test's name. The script counts those lines at the end
    # and names the tests that failed.
    #
    # The test runner says that --logfile is deprecated on its error output, once for each group and without a line
    # break. A group's error output goes into a file, and is shown after the group if it has more in it than those
    # 34 bytes.
    {
        echo '@echo off'
        echo 'setlocal'
        echo 'pushd "%~dp0.."'
        echo 'set "results=%TEMP%\mogaki-tests-%RANDOM%"'
        echo 'mkdir "%results%"'
        echo 'set ended_with_an_error='
        nth=0
        while read -r test; do
            path=${test#"$PWD/"}
            nth=$((nth + 1))
            echo "\"${path//\//\\}\" --test-threads 4 --logfile \"%results%\\$nth.txt\" 2>\"%results%\\said\" || set ended_with_an_error=1"
            echo 'for %%f in ("%results%\said") do if %%~zf gtr 34 (type "%%~f" & echo.)'
        done <<< "$tests"
        echo 'popd'
        echo 'set /a passed=0, failed=0, skipped=0'
        echo 'for /f "tokens=1" %%s in ('"'"'type "%results%\*.txt" 2^>nul'"'"') do ('
        echo '    if "%%s"=="ok" set /a passed+=1'
        echo '    if "%%s"=="failed" set /a failed+=1'
        echo '    if "%%s"=="failed:" set /a failed+=1'
        echo '    if "%%s"=="ignored" set /a skipped+=1'
        echo '    if "%%s"=="ignored:" set /a skipped+=1'
        echo ')'
        echo 'set /a total=passed+failed'
        echo 'echo.'
        echo 'echo %passed% of %total% tests passed, %skipped% skipped.'
        echo 'if %failed% gtr 0 ('
        echo '    echo Failed:'
        echo '    for /f "tokens=1,*" %%s in ('"'"'type "%results%\*.txt" 2^>nul'"'"') do ('
        echo '        if "%%s"=="failed" echo   %%t'
        echo '        if "%%s"=="failed:" echo   %%t'
        echo '    )'
        echo ')'
        echo 'if defined ended_with_an_error if %failed%==0 echo A group of tests ended with an error without naming a test. Its output is above.'
        echo 'rmdir /s /q "%results%"'
        echo 'pause'
    } | sed 's/$/\r/' > win/run-tests.cmd
    ls -l win/run-tests.cmd
    exit
fi
python3 licenses/make.py --check || exit 1
cargo test --locked --release --quiet || exit 1
# --locked takes the versions of the libraries that were tested. The other options replace the paths of this PC's
# folders, which contain the user's name and which Rust puts into a program for its messages. Cargo adds these flags
# to those in .cargo/config.toml. Of two that match a path, the last one counts. The three quotation
# marks are for a folder with an apostrophe in its name.
rust=$(rustc --print sysroot) || exit 1
cargo xwin build --locked --release --target $target --config "target.$target.rustflags = [
    '''--remap-path-prefix=$HOME=home''', '''--remap-path-prefix=$PWD=app''', '''--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo''',
    '''--remap-path-prefix=$rust=rust''', '-Clink-arg=/PDBALTPATH:%_PDB%']" || exit 1
if grep -qaF "$HOME" target/$target/release/mogaki.exe; then
    echo "The program has the path of this PC's home folder in it."; exit 1
fi
mkdir -p win
# With the ending .txt, a double-click in Windows opens the licence.
cp LICENSE win/LICENSE.txt && cp LICENSE-EXCEPTION.txt THIRD-PARTY-LICENSES.txt win/ || exit 1
# The new file replaces the old one in one step. A test that is running keeps the old file.
cp target/$target/release/mogaki.exe win/mogaki.exe.new && mv win/mogaki.exe.new win/mogaki.exe || exit 1
# The zip to release. It has one folder in it, which also keeps the runs together that the program saves there.
id=$(cargo pkgid) && zip=win/mogaki-${id##*[#@]}-windows-x64.zip || exit 1
new=$(mktemp -d) || exit 1
trap 'rm -rf "$new"' EXIT
mkdir "$new/Mogaki" && cp win/mogaki.exe win/LICENSE.txt LICENSE-EXCEPTION.txt THIRD-PARTY-LICENSES.txt "$new/Mogaki/" || exit 1
python3 -m zipfile -c "$new/zip" "$new/Mogaki" && cp "$new/zip" "$zip.new" && mv "$zip.new" "$zip" || exit 1
ls -l win/mogaki.exe win/*LICENSE*.txt "$zip"
