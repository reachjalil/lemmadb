"""Compare the reference we tested with the current stable release on postgresql.org."""
import json
from pathlib import Path
import sys
from urllib.request import urlopen


def current(releases):
    [latest] = [r for r in releases if r["current"] and r["supported"]]
    return f"{int(latest['major'])}.{int(latest['latestMinor'])}"


def check(releases, tested):
    version = current(releases)
    if tested != version:
        sys.exit(f"The reference is {tested}. Run the SQL suite and corpus against {version} and review differences before changing the reference.")


if __name__ == "__main__":
    baseline = Path(__file__).with_name("corpus19.json")
    with urlopen("https://www.postgresql.org/versions.json", timeout=30) as response:
        latest = json.load(response)
    check(latest, json.loads(baseline.read_text())["corpus"]["reference"])
    print(f"The comparison uses the latest stable PostgreSQL release, {current(latest)}.")
