"""Only on the branch try-blocks: prints what the kernel's own text says about flushes, to compare with the test"""
import glob
import re
import subprocess


def run(words):
    print(subprocess.run(words, shell=True, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, errors="replace").stdout)


run("apt-get update -qq; apt-get install -y -qq linux-source nbd-server 2>&1 | tail -2; ls -la /usr/src /usr/share/doc/nbd-server; mkdir -p /tmp/src; "
    "for it in $(find /usr/src/ -name 'linux-source*.tar*'); do tar -xf $it -C /tmp/src --wildcards '*/Documentation/block/*' '*/Documentation/filesystems/*' "
    "'*/Documentation/admin-guide/ext4*' '*/Documentation/admin-guide/xfs*' '*/fs/jbd2/*' '*/fs/ext4/fsync.c' '*/block/blk-flush.c' '*/drivers/block/nbd.c' "
    "'*/fs/btrfs/disk-io.c'; done; ls /tmp/src")
for file in glob.glob("/tmp/src/*/Documentation/block/writeback_cache_control.rst"):
    print("########", file)
    print(open(file).read())
WORDS = r"flush|FUA|barrier|volatile|write cache|power (fail|loss|cut)|reorder|async.?commit|torn"
for pattern, most in (("admin-guide/ext4.rst", 30), ("filesystems/ext4/journal.rst", 30), ("filesystems/ext4/atomic_writes.rst", 5),
                      ("filesystems/xfs/xfs-delayed-logging-design.rst", 40), ("block/data-integrity.rst", 5)):
    for file in glob.glob(f"/tmp/src/*/Documentation/{pattern}"):
        parts = [re.sub(r"\s+", " ", it) for it in re.split(r"\n\s*\n", open(file).read())]
        found = [it for it in parts if re.search(WORDS, it, re.I) and len(it) > 40]
        print(f"\n######## {file}: {len(found)}")
        for it in found[:most]:
            print("*", it[:1200])
run("cd /tmp/src/*/ && grep -n 'BARRIER\\|FLUSH\\|FUA' fs/jbd2/*.c fs/ext4/fsync.c | head -60; sed -n '/^int ext4_sync_file/,/^}/p' fs/ext4/fsync.c; "
    "sed -n '/^int jbd2_trans_will_send_data_barrier/,/^}/p' fs/jbd2/journal.c; grep -n 'WRITE_CACHE\\|FUA\\|SEND_FLUSH\\|FLUSH' drivers/block/nbd.c | head -30; "
    "grep -n 'barrier\\|FUA\\|PREFLUSH' fs/btrfs/disk-io.c | head -40")
run("for it in /usr/share/doc/nbd-server/*proto*; do zgrep -n -i -B2 -A12 'flush' $it | head -150; done")
