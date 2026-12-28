"""Only the IDs of views allocated by initdb may vary across PostgreSQL builds."""
import unittest
from unittest.mock import Mock

import system


class Catalog(unittest.TestCase):
    def test_view_identity(self):
        server = Mock()
        server.rows.return_value = [("12110", "setting", "text", "text")]
        views = {"pg_settings": ("12109", "12110")}
        old = "pg_settings 12109\n  setting text"
        self.assertEqual(system.paragraph(server, old, set(), views), old)
        for change in ("pg_settings 12109\n  setting integer", "pg_settings 43\n  setting text"):
            self.assertNotEqual(system.paragraph(server, change, set(), views), change)
        for invalid in ({}, {"another": ("12109", "12110")}, {"pg_settings": ("12109", "12111")}):
            self.assertNotEqual(system.paragraph(server, old, set(), invalid), old)

    def test_view_ids_are_unique(self):
        with self.assertRaisesRegex(ValueError, "12109"):
            system.view_ids(["pg_settings 12109", "pg_tables 12109"])
        self.assertEqual(system.view_ids(["pg_settings 12109", "pg_class 1259", "pg_tables 12033"]),
                         {"pg_settings": "12109", "pg_tables": "12033"})
