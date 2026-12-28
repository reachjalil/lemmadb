import unittest

from postgres_release import check, current


class Release(unittest.TestCase):
    def test_only_the_current_supported_release_counts(self):
        stable = dict(major="19", latestMinor="0", current=True, supported=True)
        older = dict(stable, major="18", latestMinor="7", current=False)
        future = dict(stable, major="20", latestMinor="beta1", current=False, supported=False)
        self.assertEqual(current([older, stable, future]), "19.0")
        for version in ("19.1", "20.0"):
            major, minor = version.split(".")
            with self.assertRaisesRegex(SystemExit, version):
                check([dict(stable, major=major, latestMinor=minor)], "19.0")
        for broken in ([], [stable, stable], [older, future]):
            with self.assertRaises(ValueError):
                current(broken)
