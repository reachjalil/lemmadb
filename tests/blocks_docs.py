"""Only on the branch try-blocks: prints what the kernel and the file systems say about flushes, to compare with the test"""
import glob
import gzip
import html
import re
import subprocess


def run(words):
    return subprocess.run(words, shell=True, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT).stdout


print(run("apt-get update -qq; mkdir -p /tmp/doc && cd /tmp/doc && apt-get download linux-doc nbd-client btrfs-progs e2fsprogs xfsprogs mount "
          "2>&1 | tail -3; apt-get install -y -qq linux-doc 2>&1 | tail -3; mkdir -p all/kernel; cp -R /usr/share/doc/linux-doc* all/kernel; ls all/kernel; for it in *.deb; do dpkg -x $it all; done; ls all/usr/share/doc | head -20; uname -r"))
files = [it for it in glob.glob("/tmp/doc/all/**/*", recursive=True) if re.search(
    r"writeback_cache_control|admin-guide/ext4\.|ext4/journal|xfs-delayed|btrfs\.5|ext4\.5|mount\.8|xfs\.5|/barrier|driver-api/libata|nbd", it)]
print("\n".join(files)[:3000])
WORDS = r"flush|FUA|barrier|volatile|write cache|power (fail|loss|cut)|reorder|fsync|async.?commit|torn|atomic"
for file in files:
    try:
        text = (gzip.open if file.endswith(".gz") else open)(file, "rt", errors="replace").read()
    except OSError:
        continue
    text = html.unescape(re.sub(r"<[^>]+>", "", text))
    parts = [re.sub(r"\s+", " ", it) for it in re.split(r"\n\s*\n|\n\.(?:TP|PP|sp|IP)", text)]
    found = [it for it in parts if re.search(WORDS, it, re.I) and len(it) > 40]
    print(f"\n######## {file}: {len(found)}")
    for it in found[:60 if "writeback" in file else 25]:
        print("*", it[:900])
