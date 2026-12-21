"""Tests for the bounded stopped-state soak diagnostics."""
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from host_soak import TURN_RECORD, stopped_database, stopped_ledgers


class StoppedState(unittest.TestCase):
    def test_quick_and_full_checks_distinguish_index_inconsistency(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory).resolve() / "host.db"
            db = sqlite3.connect(path)
            db.executescript("""
                CREATE TABLE agents(status TEXT, archived INTEGER);
                CREATE TABLE queue(dispatch TEXT, held INTEGER);
                CREATE INDEX agents_status ON agents(status);
                INSERT INTO agents VALUES ('idle', 0), ('private value', 0), ('running', 1);
                INSERT INTO queue VALUES ('pending', 1), ('private value', 0), ('imported', 1);
            """)
            # Change the declared index columns without rebuilding its records.
            db.executescript("""
                PRAGMA writable_schema=ON;
                UPDATE sqlite_schema SET sql='CREATE INDEX agents_status ON agents(archived)'
                WHERE name='agents_status';
            """)
            db.close()
            before = path.read_bytes()
            result = stopped_database(path)
            self.assertEqual(result["quickCheck"], "ok")
            self.assertEqual(result["integrity"], "failed")
            self.assertEqual(result["agents"], {"archived": 1, "idle": 1, "other": 1})
            self.assertEqual(result["queue"], {"held": 1, "imported": 1, "other": 1})
            self.assertEqual(result["unresolvedQueue"], 2)
            self.assertNotIn("private value", repr(result))
            self.assertEqual(path.read_bytes(), before)

    def test_large_ledger_and_exact_row_boundary(self):
        with tempfile.TemporaryDirectory() as directory:
            ledger = Path(directory)
            count = 100_000
            (ledger / "0.timings").write_bytes(b"".join(
                TURN_RECORD.pack(n, 1, 2) for n in range(count)
            ))
            (ledger / "1.timings").write_bytes(
                TURN_RECORD.pack(0, 1, 2) + TURN_RECORD.pack(0, 1, 2) + b"x"
            )
            with patch("host_soak.FAILURE_SCAN_ROWS", count + 2):
                result = stopped_ledgers(ledger, [count - 1, 2, 1])
                self.assertFalse(result["partial"])
                self.assertEqual(result["completeScans"], 3)
                self.assertEqual(result["contiguousWorkers"], 1)
                self.assertEqual(result["providerExtra"], 2)
                self.assertEqual(result["confirmedMissing"], 2)
                self.assertEqual(result["malformedRecords"], 1)
            with patch("host_soak.FAILURE_SCAN_ROWS", count - 1):
                result = stopped_ledgers(ledger, [count - 1])
                self.assertTrue(result["partial"])
                self.assertEqual(result["providerRecords"], count - 1)
                self.assertEqual(result["confirmedScanned"], 0)


if __name__ == "__main__":
    unittest.main()
