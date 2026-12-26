use alloc::{
    string::{String, ToString},
    sync::Arc,
};

use ax_fs_ng::vfs::current_fs_context;
use ax_runtime::hal::cpu::user::UserContext;
use linux_raw_sys::general::RLIMIT_NPROC;

use crate::{
    file::{FD_TABLE, FileTable, new_file_table_scope},
    mm::{MmHandle, load_user_app, new_user_image_builder},
    namespace::NsProxy,
    pseudofs::{self, dev::tty},
    sync::{Mutex, RawSpinRwLock},
    task::{
        PidReservation, PidReservationKind, Process, ProcessData, ProcessDataInit, ProcessImage,
        ROOT_PID_NS, Tgid, Thread, Tid, TidNumber, UserThreadOptions, initial_nproc_limit,
        new_user_task, prepare_user_thread, spawn_alarm_task,
    },
    tracepoint::tracepoint_init,
};

/// Initialize and run initproc.
pub fn init(args: &[String], envs: &[String]) {
    init_candidates(&[args[0].clone()], &args[1..], envs);
}

// One streaming reader per LTP group. Keep the original case boundaries,
// result summaries and diagnostics. Helpers invoked without arguments can
// print megabytes of identical errors or ever-growing paths in a few seconds.
// Retain at most two short summaries while checking for cleanup retries.
// @ltp reports case number, guest uptime and elapsed seconds, including
// wrapper cleanup. Keep the script separate from the shell format string.
const LTP_LOG: &str = r#"
function uptime(    line) {
    getline line < "/proc/uptime"
    close("/proc/uptime")
    return line + 0
}
function emit() { print; fflush() }
# Legacy LTP numbers every result, even in a recursive signal handler.
# Ignore only that counter. Keep the first and last original line, and
# never merge different messages, PIDs, or independent test cases.
function flush_errors() {
    if (copies > 1) print "@repeated_errors", copies - 1
    if (copies) print last_error
    error_key = last_error = ""
    copies = 0
}
function report_error(    key) {
    key = $0
    if ($2 ~ /^[0-9]+$/ && $3 ~ /^(TFAIL|TBROK|TWARN|TCONF)$/) {
        sub(/^[^[:space:]]+[[:space:]]+[0-9]+[[:space:]]+/, "", key)
        key = $1 " " key
    }
    if (key == error_key) {
        copies++
        last_error = $0
    } else {
        flush_errors()
        error_key = key
        emit()
    }
}
# Some LTP versions reenter cleanup on a cgroup error and report the
# same test results repeatedly, incrementing broken until the process
# dies. Keep the last complete summary, the distinct errors and the real
# exit status. Independent subtests must still have separate summaries.
function flush_summary() {
    if (repeats) print "@cgroup_cleanup_retries", repeats
    if (saved != "") print saved
    if (diag != "") printf "%s", diag
    saved = last_diag = diag = ""
    repeats = retry = 0
}
function finish_summary() {
    if (!retry || signature != previous || broken <= last_broken)
        flush_summary()
    else {
        if (diag != last_diag) printf "%s", diag
        last_diag = diag
        diag = ""
        repeats++
    }
    saved = buf
    previous = signature
    last_broken = broken
    buf = ""
    stage = retry = 0
}
BEGIN { status = 1; split("passed failed broken skipped warnings", keys, " ") }
$1 == trailer && NF == 2 { status = $2; exit }
# The results page embeds serial output in HTML. Even an unterminated
# tag in a filename can swallow subsequent case boundaries on export.
/[<>&[:cntrl:]]/ {
    gsub(/</, "[lt]")
    gsub(/>/, "[gt]")
    gsub(/&/, "[amp]")
    gsub(/[[:cntrl:]]/, " ")
}
stage {
    if (NF == 2 && $1 == keys[stage] && $2 ~ /^[0-9]+$/) {
        buf = buf "\n" $0
        if (stage == 3) broken = $2 + 0
        else signature = signature ":" $2
        if (++stage == 6) finish_summary()
        next
    }
    flush_summary()
    print buf
    buf = ""
    stage = 0
}
# A short LTP kernel bug hint can appear either side of the error.
# Preserve order on unrelated output or interruption, and cap lookahead.
saved != "" && length(diag) + length($0) < 1024 && (/^tst_cgroup[.]c:[0-9]+: TBROK:/ || /^HINT: / || (diag ~ /HINT: / && /https?:\/\//)) {
    if (/^tst_cgroup[.]c:[0-9]+: TBROK:/) retry = 1
    diag = diag $0 "\n"
    next
}
saved != "" && NF == 0 { next }
active && /^Summary:$/ {
    flush_errors()
    if (!retry) flush_summary()
    buf = $0
    signature = ""
    stage = 1
    next
}
saved != "" { flush_summary() }
active && /TFAIL|TBROK|TWARN|TCONF/ && !/^(RUN LTP CASE |FAIL LTP CASE |#### OS COMP TEST GROUP )/ {
    report_error()
    next
}
error_key != "" { flush_errors() }
/^RUN LTP CASE / {
    count++
    start = uptime()
    extra = omitted = 0
    active = 1
    emit()
    next
}
/^FAIL LTP CASE / {
    now = uptime()
    emit()
    if (omitted) print "@omitted", omitted
    if (count % 32 == 0 || now - start >= 2) {
        printf "@ltp %d %.2f %.2f\n", count, now, now - start
        fflush()
    }
    active = 0
    next
}
!active || /^#### OS COMP TEST GROUP / { emit(); next }
/^Summary:|^(passed|failed|broken|skipped|warnings)[[:space:]]|^@ltp-late / {
    emit()
    next
}
/TPASS[[:space:]]*:|TINFO[[:space:]]*:|^[[:space:]]*$/ { next }
{
    extra += length($0) + 1
    if (extra <= 768) emit()
    else omitted++
}
END { flush_errors(); flush_summary(); if (stage) print buf; exit status }
"#;

/// Builds the fallback init command for the OS competition disk image.
///
/// The competition root filesystem is an ext4 image containing only the
/// per-libc `glibc`/`musl` test directories and no `/bin/sh` or `/init`.
/// The kernel must discover the test scripts itself, run each group with the
/// shell bundled in the image, and power the machine off afterwards.
fn competition_test_runner() -> Option<(String, alloc::vec::Vec<String>)> {
    let mut busybox = None;
    for candidate in ["/glibc/busybox", "/musl/busybox"] {
        if current_fs_context().lock().resolve(candidate).is_ok() {
            busybox = Some(candidate.to_string());
            break;
        }
    }
    let busybox = busybox?;
    // /tmp is a fresh tmpfs here. Keep the shell implementation available
    // for scripts, standalone workers, and builds without the helper.
    let runner = include_bytes!(concat!(env!("OUT_DIR"), "/ltp-runner"));
    let install = if !runner.is_empty()
        && current_fs_context()
            .lock()
            .write("/tmp/ltp-runner", runner)
            .is_ok()
    {
        "/bin/busybox chmod 755 /tmp/ltp-runner"
    } else {
        ""
    };
    // The competition rootfs only contains `/glibc` and `/musl`; each holds a
    // libc's loader and libraries.  Point `/lib`, `/lib64`, `/usr/lib`, and
    // `/usr/lib64` at the active libc's `lib` directory and export
    // `LD_LIBRARY_PATH` (the LoongArch glibc loader only searches
    // `/usr/lib64` by default).  `/bin` is populated from a *copy* of busybox
    // rather than a symlink into a libc directory, so a test that chmods its
    // own test directory cannot take down the init shell.
    // `/bin/bash` is a small wrapper because the bundled busybox is built
    // without a `bash` applet name.
    //
    // The musl `libc.so` doubles as its dynamic linker, so add the
    // `ld-musl-*` names the test binaries request.  The basic tests under
    // `/musl` are static PIE built against the glibc loader, so make that
    // loader available there too.  `basic_testcode.sh` also runs
    // `./run-all.sh`, which the image ships without an execute bit.
    //
    // lmbench is the long-running benchmark group and needs a larger budget on
    // emulated RISC-V.  LTP contains thousands of cases, some of which wait on
    // a console password prompt, so each case gets its own timeout and the
    // whole group is bounded.  Each case also runs in its own session through
    // a supervisor or a small wrapper shell: some LTP helper programs are invoked by the
    // image's flat `testcases/bin` loop with missing arguments and call
    // `kill(0, SIGUSR1)` during cleanup, which would otherwise kill the test
    // runner shell and skip the remaining cases. The supervisor leads the
    // session so tests that call `setsid()` or
    // `setpgid()` themselves still behave normally.  A case that is killed by
    // signal or leaves a mount under `/tmp` gets its session processes killed,
    // its loop devices detached, its tmpfs mounts unmounted, and its temporary
    // directories removed; otherwise the 1G guest can exhaust memory and panic
    // in the allocator.  A timed-out group gets a grace period so the orphaned
    // case cleanup can finish before the next group starts.  If a group
    // boundary command is killed at the budget, close its group marker
    // explicitly so the evaluator can still attribute the output produced
    // before the timeout.
    let script = alloc::format!(
        r#"{busybox} mkdir -p /bin
{busybox} rm -f /bin/busybox
{busybox} cp {busybox} /bin/busybox
{busybox} chmod 755 /bin/busybox
/bin/busybox --install -s /bin
{install}
/bin/busybox mkdir -p /usr/bin /etc
# Minimal locked accounts for images without a local user database.
if [ ! -e /etc/passwd ] && [ ! -L /etc/passwd ]; then
  echo 'root:!:0:0:root:/root:/bin/sh' > /etc/passwd
  echo 'nobody:!:65534:65534:nobody:/:/bin/false' >> /etc/passwd
fi
if [ ! -e /etc/group ] && [ ! -L /etc/group ]; then
  echo 'root:x:0:' > /etc/group
  echo 'daemon:x:1:' >> /etc/group
  echo 'nogroup:x:65534:' >> /etc/group
fi
/bin/busybox ln -sf /bin/busybox /usr/bin/env
echo '#!/bin/sh' > /bin/bash
echo 'exec /bin/busybox sh "$@"' >> /bin/bash
/bin/busybox chmod 755 /bin/bash
{busybox} cat > /tmp/ltp_gc.sh <<'LTP_GC_EOF'
#!/bin/sh
# /proc/mounts is a parent-first walk. Detach leaves before their
# parents, including repeated paths for mounts stacked at the same root.
i=0
while [ "$i" -lt 2 ]; do
  /bin/busybox awk '$2 ~ /^\/tmp\// {{mp[++n]=$2}} END {{while (n) print mp[n--]}}' /proc/mounts > /tmp/ltp_gc_mounts.$$
  [ -s /tmp/ltp_gc_mounts.$$ ] || break
  while IFS= read -r mp; do
    /bin/busybox umount "$mp" 2>/dev/null
  done < /tmp/ltp_gc_mounts.$$
  i=$((i + 1))
done
/bin/busybox rm -f /tmp/ltp_gc_mounts.$$
for d in /dev/loop[0-9]*; do
  if [ -b "$d" ]; then /bin/busybox losetup -d "$d" 2>/dev/null; fi
done
# Do not recursively delete through a still-mounted bind or loop image.
/bin/busybox grep -q ' /tmp/LTP_' /proc/mounts
if [ "$?" = 1 ]; then /bin/busybox rm -rf /tmp/LTP_* 2>/dev/null; fi
exit 0
LTP_GC_EOF
{busybox} cat > /tmp/ltp_cleanup.sh <<'LTP_CLEANUP_EOF'
#!/bin/sh
exec </dev/null >/dev/null 2>&1
sid=$1
# Read each stat independently. A disappearing process must not abort
# the whole scan. The last ") " terminates comm, which may contain spaces.
in_session() {{
  IFS= read -r stat < "$1" || return 1
  case "$stat" in *") "*) ;; *) return 1 ;; esac
  set -- ${{stat##*) }}
  [ "$1" != Z ] && [ "$4" = "$sid" ]
}}
# The shell reads one byte per syscall, and procfs regenerates stat
# on every read. Use buffered getline to prefilter the session. Open
# each path explicitly so an exiting task cannot abort the whole scan.
session_candidates() {{
  /bin/busybox awk -v sid="$sid" 'BEGIN {{
    for (i = 1; i < ARGC; i++) {{
      path = ARGV[i]
      if ((getline line < path) > 0) {{
        sub(/^.*\) /, "", line)
        split(line, fields, " ")
        if (fields[1] != "Z" && fields[4] == sid) print path
      }}
      close(path)
    }}
    exit
  }}' /proc/[0-9]*/stat || printf '%s\n' /proc/[0-9]*/stat
}}
i=0
while [ "$i" -lt 5 ]; do
  found=0
  for f in $(session_candidates); do
    pid=${{f#/proc/}}
    pid=${{pid%/stat}}
    [ "$pid" != "$sid" ] || continue
    # Recheck membership immediately before signalling a possibly reused PID.
    in_session "$f" && kill -9 "$pid" && found=1
  done
  [ "$found" = 1 ] || break
  i=$((i + 1))
  /bin/busybox sleep 0.02
done
# Unmounting cgroup2 does not remove its directories. Limit cleanup
# to the case PID and workers verified by the supervisor before TERM.
parent=/tmp/cgroup_unified/ltp
if [ -d "$parent" ] && /bin/busybox grep -q ' /tmp/cgroup_unified cgroup2 ' /proc/mounts; then
  removed=0
  for owner in "$3" $4; do
    case "$owner" in ''|*[!0-9]*) continue ;; esac
    cg=$parent/test-$owner
    [ -d "$cg" ] || continue
    /bin/busybox find "$cg" -xdev -depth -type d -exec /bin/busybox rmdir '{{}}' +
    [ -d "$cg" ] || removed=1
  done
  # The parent also delegates controllers. Retire the shared scaffold
  # only if we removed a test and there are no other subgroups.
  if [ "$removed" = 1 ] &&
     others=$(/bin/busybox find "$parent" -mindepth 1 -maxdepth 1 -type d ! -name drain) &&
     [ -z "$others" ]; then
    /bin/busybox rmdir "$parent/drain" "$parent"
  fi
fi
/bin/busybox sh /tmp/ltp_gc.sh
exit "${{2:-0}}"
LTP_CLEANUP_EOF
{busybox} cat > /tmp/ltp_case.sh <<'LTP_CASE_EOF'
#!/bin/sh
# The image may default to hush, which loses eval-created local
# variables in the LTP shell timer. Use the image's ash for sh scripts.
export LTP_COLORIZE_OUTPUT=n
# The flat image loop also starts workers normally supervised by another
# script. Supply their missing stop signal only for direct, no-argument
# launches. The parent tests run their own workers and timers unchanged.
work=
worker=
stop=
if [ "$#" = 1 ]; then
  case "$1" in
    ltp/testcases/bin/cgroup_regression_[356]_[12].sh)
      stop=USR1
      set -- "$PWD/$1"
      work=/tmp/LTP_worker.$$
      /bin/busybox mkdir "$work" && cd "$work" && /bin/busybox mkdir cgroup || exit 1
      case "$1" in
        */cgroup_regression_3_1.sh)
          # This worker would otherwise loop over /0. Give it an isolated
          # child of the real cgroup hierarchy, as its controller does.
          if /bin/busybox mount -t cgroup2 none cgroup && /bin/busybox mkdir "cgroup/worker.$$"; then
            worker="$work/cgroup/worker.$$"
            set -- "$1" "$worker"
          else
            cd /
            /bin/busybox sh /tmp/ltp_gc.sh
            exit 1
          fi ;;
      esac ;;
    ltp/testcases/bin/fs_racer_file_list.sh|ltp/testcases/bin/fs_racer_dir_test.sh|ltp/testcases/bin/cpuhotplug_do_disk_write_loop)
      # These infinite workers otherwise enumerate / or write in the
      # suite directory when the controller has supplied no workspace.
      stop=TERM
      set -- "$PWD/$1"
      work=/tmp/LTP_worker.$$
      /bin/busybox mkdir "$work" && cd "$work" && /bin/busybox mkdir race || exit 1
      export TMP="$work"
      case "$1" in
        */fs_racer_file_list.sh) set -- "$1" "$work/race" ;;
      esac ;;
    ltp/testcases/bin/cgroup_fj_proc|ltp/testcases/bin/cgroup_regression_fork_processes|ltp/testcases/bin/fork_exec_loop|ltp/testcases/bin/cpuhotplug_do_spin_loop)
      stop=TERM ;;
  esac
fi
case "$1" in
  *.sh)
    if [ -x /bin/ash ] && [ -x "$1" ] && IFS= read -r interp < "$1"; then
      case "$interp" in
        '#!/bin/sh'|'#! /bin/sh') set -- /bin/busybox ash "$@" ;;
      esac
    fi ;;
esac
if [ -n "$stop" ]; then
  set -- /bin/busybox timeout -s "$stop" 1 "$@"
fi
/bin/busybox timeout -s TERM 8 /bin/busybox timeout -s KILL 12 "$@" </dev/null
rc=$?
if [ -n "$work" ]; then
  cd /
  if [ -n "$worker" ]; then
    /bin/busybox rmdir "$worker/0" "$worker" 2>/dev/null
  fi
fi
if [ -n "$stop" ] || [ "$rc" -ge 128 ] || /bin/busybox grep -q '/tmp/' /proc/mounts 2>/dev/null; then
  /bin/busybox setsid /bin/busybox sh /tmp/ltp_cleanup.sh "$$" </dev/null >/dev/null 2>&1
fi
exit "$rc"
LTP_CASE_EOF
{busybox} chmod 755 /tmp/ltp_gc.sh /tmp/ltp_cleanup.sh /tmp/ltp_case.sh
bb=/bin/busybox
if [ -d /musl/lib ]; then
  for loader in ld-musl-riscv64.so.1 ld-musl-riscv64-sf.so.1 ld-musl-riscv64-lp64d.so.1 ld-musl-loongarch-lp64d.so.1 ld-musl-loongarch64.so.1 ld-musl-aarch64.so.1 ld-musl-x86_64.so.1; do
    $bb ln -sf libc.so /musl/lib/$loader
  done
  for loader in ld-linux-riscv64-lp64d.so.1 ld-linux-loongarch-lp64d.so.1 ld-linux-aarch64.so.1 ld-linux-x86-64.so.2; do
    if [ -e /glibc/lib/$loader ]; then $bb ln -sf /glibc/lib/$loader /musl/lib/$loader; fi
  done
  for lib in libc.so.6 libm.so.6 libm.so; do
    if [ -e /glibc/lib/$lib ]; then $bb ln -sf /glibc/lib/$lib /musl/lib/$lib; fi
  done
fi
export PATH=/bin:/usr/bin:/sbin:/usr/sbin
for script in basic_testcode.sh busybox_testcode.sh lua_testcode.sh libcbench_testcode.sh libctest_testcode.sh cyclictest_testcode.sh iozone_testcode.sh lmbench_testcode.sh iperf_testcode.sh netperf_testcode.sh unixbench_testcode.sh ltp_testcode.sh; do
  for dir in /glibc /musl; do
    if [ -d "$dir" ] && [ -f "$dir/$script" ]; then
      libc=${{dir##*/}}
      $bb rm -f /lib /lib64 /usr/lib /usr/lib64
      $bb ln -s "$dir/lib" /lib
      $bb ln -s "$dir/lib" /lib64
      $bb ln -s "$dir/lib" /usr/lib
      $bb ln -s "$dir/lib" /usr/lib64
      if [ -f "$dir/basic/run-all.sh" ]; then $bb chmod 755 "$dir/basic/run-all.sh"; fi
      export PATH=/bin:/usr/bin:/sbin:/usr/sbin:"$dir/ltp/testcases/bin"
      export LD_LIBRARY_PATH="$dir/lib"
      export LTPROOT="$dir/ltp"
      read begin junk < /proc/uptime
      echo "@begin $libc $script $begin"
      if [ "$script" = ltp_testcode.sh ]; then
        $bb sh /tmp/ltp_gc.sh
        # Keep the original exit code and case name. The last write of a
        # command need not end in LF. Avoid forking basename at either
        # boundary, especially after the case has finished near timeout.
        $bb cat > /tmp/ltp_$libc.sh <<'LTP_START_EOF'
export LTP_COLORIZE_OUTPUT=n
run_ltp_case() {{
  case "$1" in
    */cgroup_regression_[356]_[12].sh|*/cgroup_fj_proc|*/cgroup_regression_fork_processes|*/fork_exec_loop|*/cpuhotplug_do_disk_write_loop|*/cpuhotplug_do_spin_loop|*/fs_racer_file_list.sh|*/fs_racer_dir_test.sh) ;;
    *.sh)
      if [ -x /tmp/ltp-runner ] && [ -x /bin/ash ] && [ -x "$1" ] && IFS= read -r interp < "$1"; then
        case "$interp" in
          '#!/bin/sh'|'#! /bin/sh')
            /tmp/ltp-runner /bin/busybox ash "$@" </dev/null
            return $? ;;
        esac
      fi ;;
    *)
      if [ -x /tmp/ltp-runner ]; then
        /tmp/ltp-runner "$@" </dev/null
        return $?
      fi ;;
  esac
  /bin/busybox setsid /bin/busybox sh /tmp/ltp_case.sh "$@" </dev/null
}}
LTP_START_EOF
        $bb sed -e 's|$(basename "$file")|${{file##*/}}|g' \
          -e '/^ *echo "FAIL LTP CASE /i\  echo' \
          -e 's|^ *"\$file"|  run_ltp_case "$file"|' \
          "$dir/$script" >> /tmp/ltp_$libc.sh
        # Send the group status through the pipe. An orphaned helper may
        # retain the write end after timeout, so do not wait for EOF.
        (
          cd "$dir" && $bb timeout -s KILL 1200 $bb sh /tmp/ltp_$libc.sh
          printf '\n@ltp-end-%s %s\n' "$$" "$?"
        ) 2>&1 | $bb awk -v trailer="@ltp-end-$$" '{LTP_LOG}'
        rc=$?
        if [ "$rc" -ne 0 ]; then $bb sleep 20; fi
        $bb sh /tmp/ltp_gc.sh
      elif [ "$script" = lmbench_testcode.sh ]; then
        ( cd "$dir" && $bb timeout -s KILL 1800 $bb sh "$script" )
        rc=$?
      elif [ "$script" = unixbench_testcode.sh ]; then
        ( cd "$dir" && $bb timeout -s KILL 900 $bb sh "$script" )
        rc=$?
      else
        ( cd "$dir" && $bb timeout -s KILL 600 $bb sh "$script" )
        rc=$?
      fi
      if [ "$rc" -ne 0 ]; then
        echo '#### OS COMP TEST GROUP END '"${{script%_testcode.sh}}-$libc"' ####'
      fi
      read end junk < /proc/uptime
      echo "@end $libc $script $end $rc"
    fi
  done
done
$bb poweroff -f
"#
    );
    let args = alloc::vec![busybox.clone(), "sh".to_string(), "-c".to_string(), script];
    Some((busybox, args))
}

/// Starts an init candidate on the root already selected during boot.
pub fn init_candidates(paths: &[String], init_args: &[String], envs: &[String]) {
    // Install task-context diagnostics and contention backoff before userspace.
    crate::rdrive_osal::init();

    crate::stop_machine::init();
    crate::trap::init_handlers();
    static_keys::global_init();
    crate::cgroup::init();

    tracepoint_init().expect("Failed to initialize tracepoints");

    crate::ebpf::init_ebpf();
    crate::perf::perf_event_init();
    crate::kmod::init_kmod();

    // DRM uses the same Starry task, fd, user-memory and eventfd services
    // regardless of which GPU backend owns the device.
    crate::pseudofs::dev::init_drm_kapi();

    pseudofs::mount_all().expect("Failed to mount pseudofs");
    crate::file::epoll::start_epoll_notify_worker();
    spawn_alarm_task();
    crate::mm::spawn_reclaimer_task();
    pseudofs::usbfs::start_event_pump();

    ax_alloc::register_page_reclaim_fn(ax_fs_ng::vfs::page_cache_reclaim);
    // Keep 1/64 of RAM (up to 16 MiB) for fault recovery and teardown.
    let pages = crate::mm::managed_ram_bytes() / ax_memory_addr::PAGE_SIZE_4K;
    ax_alloc::set_page_reserve((pages / 64).min(4096));

    let mut selected = None;
    if let Some((shell, args)) = competition_test_runner()
        && let Ok(loc) = current_fs_context().lock().resolve(&shell)
    {
        let mut builder =
            new_user_image_builder().expect("Failed to create unpublished user address space");
        match load_user_app(
            &mut builder,
            loc.clone(),
            &shell,
            &args,
            envs,
            &crate::task::Cred::root(),
        ) {
            Ok(image) => selected = Some((loc, builder, image, args)),
            Err(error) => warn!("Failed to execute competition shell {shell}: {error:?}"),
        }
    }
    if selected.is_none() {
        for candidate in paths {
            let Ok(loc) = current_fs_context().lock().resolve(candidate) else {
                continue;
            };
            let mut builder = new_user_image_builder()
                .expect("Failed to create unpublished user address space");
            let mut args = alloc::vec![candidate.clone()];
            args.extend_from_slice(init_args);
            match load_user_app(
                &mut builder,
                loc.clone(),
                candidate,
                &args,
                envs,
                &crate::task::Cred::root(),
            ) {
                Ok(image) => {
                    selected = Some((loc, builder, image, args));
                    break;
                }
                Err(error) => warn!("Failed to execute init {candidate}: {error:?}"),
            }
        }
    }
    let (loc, image_builder, loaded_image, args) =
        selected.unwrap_or_else(|| panic!("No working init found among candidates: {paths:?}"));
    let path = loc
        .absolute_path()
        .expect("Failed to get executable absolute path");
    let name = loc.name().into_owned();

    let prepared_image = image_builder
        .finish(loaded_image)
        .expect("loaded init image token no longer matches its address space");
    let (uspace, entry_vaddr, ustack_top, auxv) = prepared_image.into_parts();

    let uctx = UserContext::new(entry_vaddr.into(), ustack_top, 0);

    // PID 1 must really be 1: the init process is the root of the process
    // hierarchy and userspace (e.g. systemd's `getpid() == 1` system-manager
    // check) relies on it. The scheduler task id is an internal counter that is
    // already past 1 by the time we spawn the user init (kernel helper tasks
    // took the low ids), so we pin the user-visible pid/tid to 1 and leave the
    // scheduler id untouched. `Thread::tid` is already decoupled from the
    // scheduler id (see its field doc), so this only requires the table keys to
    // follow the thread tid rather than `task.id()`.
    const INIT_PID: u32 = 1;
    let reservation = PidReservation::reserve(&ROOT_PID_NS, PidReservationKind::ProcessLeader)
        .expect("failed to reserve init PID identity");
    let pid = reservation
        .number_in(&ROOT_PID_NS)
        .expect("init PID reservation has no root binding")
        .get();
    assert_eq!(pid, INIT_PID);
    let identity = reservation.identity();
    let tid_lease = identity
        .acquire_role::<Tid>()
        .expect("failed to acquire init TID role");
    let tgid_lease = identity
        .acquire_role::<Tgid>()
        .expect("failed to acquire init TGID role");
    let proc = Process::new_init(identity.clone()).expect("failed to prepare init process");
    proc.add_thread(TidNumber::try_from(pid).expect("init TID must be non-zero"));

    // Initial console descriptors do not assign a controlling terminal to
    // PID 1. A userspace session leader claims it with TIOCSCTTY.

    let proc = ProcessData::new(
        proc,
        identity.clone(),
        tgid_lease,
        ProcessDataInit::new(
            ProcessImage::new(
                path.to_string(),
                Arc::new(args.to_vec()),
                Arc::new(envs.to_vec()),
                auxv,
                "/".to_string(),
                "/".to_string(),
            ),
            MmHandle::from_arc(Arc::new(Mutex::new(uspace)))
                .expect("init MM identity must be unique"),
            Arc::default(),
            NsProxy::new_root(),
            None,
            TidNumber::try_from(pid).expect("init TID must be non-zero"),
        ),
    );
    proc.rlimit_update(RLIMIT_NPROC)
        .replace(initial_nproc_limit());
    // SAFE-EXPECT: failing to attach init would violate the kernel's process accounting invariant.
    crate::cgroup::attach_initial_process(&identity)
        .expect("Failed to attach init process to cgroup root");

    let mut scope = scope_local::Scope::new();
    let mut fd_table = FileTable::new();
    crate::file::add_stdio(&mut fd_table).expect("Failed to add stdio");
    *FD_TABLE.scope_mut(&mut scope) = new_file_table_scope(Arc::new(RawSpinRwLock::new(fd_table)));

    let thr = Thread::new(
        identity.clone(),
        tid_lease,
        proc,
        None,
        starry_signal::SignalSet::default(),
        scope,
    )
    .expect("failed to prepare init thread state");
    let prepared_task = prepare_user_thread(
        new_user_task(
            uctx,
            0,
            TidNumber::try_from(pid).expect("init TID must be non-zero"),
        ),
        thr,
        UserThreadOptions::new(&name).expect("failed to prepare init thread name"),
    )
    .expect("failed to prepare init task");
    let staged_task = prepared_task.stage().expect("failed to stage init task");
    let published_identity = reservation
        .publish()
        .expect("failed to publish init PID identity");
    debug_assert!(Arc::ptr_eq(&published_identity, &identity));
    staged_task.with_task(|task| task.as_thread().attach_pid_task(task));
    tty::arm_console_irq();
    let task = staged_task.activate();

    // Reap the initial scheduler thread, which may exit while init's peers
    // remain alive. Only do_exit's last-thread owner decides that init died.
    // Userspace owns normal shutdown through reboot(2); the bootstrap thread
    // must neither return nor poll a second process-lifecycle state here.
    let _exit_code = task.join();
    crate::task::future::block_on(core::future::pending::<()>());
}
