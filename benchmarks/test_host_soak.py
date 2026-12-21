"""Tests for the bounded soak diagnostics."""
from pathlib import Path
import json
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from host_soak import slow_checkpoint_summary
from host_soak import (
    CHECKPOINT_BUCKETS_US, Failure, TURN_RECORD, checkpoint_summary, slow_enqueue_summary,
    slow_turn_summary, stopped_database, stopped_ledgers, reconcile_stopped_turns,
)


class SlowTurnDiagnostics(unittest.TestCase):
    def test_optional_record_validates_shape_and_clock(self):
        self.assertIsNone(slow_turn_summary([b"older log"]))
        sample = dict(finishedAtUs=90000, terminal=True, sqlUs=4000, commitUs=10000, postCommitUs=2000)

        def line(records):
            payload = dict(event="sqlite_slow_turn_write", format=1, thresholdUs=16000,
                           capacity=64, records=records)
            return b"sqlite_slow_turn_write " + json.dumps(payload).encode("ascii")

        self.assertEqual(slow_turn_summary([line([sample])]), [sample])
        for invalid in [
            [line([sample]), line([sample])],
            [line([{**sample, "agentId": "private"}])],
            [line([{**sample, "terminal": 1}])],
            [line([{**sample, "commitUs": -1}])],
            [line([{**sample, "finishedAtUs": 100}])],
            [line([sample, {**sample, "finishedAtUs": 80000}])],
        ]:
            with self.assertRaises(Failure):
                slow_turn_summary(invalid)


class SlowEnqueueDiagnostics(unittest.TestCase):
    sample = dict(finishedAtUs=30000, sqlUs=4999, commitUs=9999, postCommitUs=1000)

    def line(self, rows, **fields):
        body = {"event": "sqlite_slow_enqueue", "format": 1, "rows": rows, **fields}
        return b"sqlite_slow_enqueue " + json.dumps(body).encode("ascii")

    def test_optional_and_bounded_in_checkpoint_summary(self):
        histogram = dict(count=0, sumUs=0, maxUs=0, buckets=[0] * (len(CHECKPOINT_BUCKETS_US) + 1))
        outcomes = dict.fromkeys(("complete", "incomplete", "busy", "error"), histogram)
        checkpoint = json.dumps(dict(
            event="sqlite_checkpoint_diagnostics", format=1, bucketUpperUs=list(CHECKPOINT_BUCKETS_US),
            metrics=dict(passive=outcomes, trim=outcomes, writerQueue=histogram, writerWork=histogram),
        )).encode("ascii")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "host.log"
            path.write_bytes(checkpoint + b"\n")
            self.assertNotIn("recentSlowEnqueue", checkpoint_summary(path, 0))
            for rows in ([], [self.sample] * 64):
                path.write_bytes(b"\n".join((checkpoint, self.line(rows))))
                self.assertEqual(checkpoint_summary(path, 0)["recentSlowEnqueue"], rows)
            path.write_bytes(b"\n".join((checkpoint, self.line([], extra="private"))))
            with self.assertRaisesRegex(Failure, "^invalid_slow_enqueue_diagnostics$"):
                checkpoint_summary(path, 0)

    def test_present_but_malformed_reports_are_not_treated_as_absent(self):
        valid = self.line([self.sample])
        invalid = [
            [valid, valid], [b"sqlite_slow_enqueue"], [valid + b" " * 12288],
            [valid.replace(b'"format": 1', b'"format": 9, "format": 1')],
            [valid.replace(b'"sqlUs": 4999', b'"sqlUs": "private", "sqlUs": 4999')],
            [self.line([], format=True)], [self.line([], event="wrong")],
            [self.line([self.sample] * 65)],
            *([self.line([{**self.sample, **fields}])] for fields in (
                {"agentId": "private"}, {"commitUs": -1}, {"sqlUs": True},
                {"postCommitUs": 2**64}, {"postCommitUs": 999}, {"finishedAtUs": 15997},
            )),
            [self.line([self.sample, {**self.sample, "finishedAtUs": 29999}])],
        ]
        for lines in invalid:
            with self.assertRaisesRegex(Failure, "^invalid_slow_enqueue_diagnostics$"):
                slow_enqueue_summary(lines)


class SlowCheckpointDiagnostics(unittest.TestCase):
    sample = dict(finishedAtUs=40000, durationUs=20000, kind="passive", result="incomplete")

    def line(self, records, **fields):
        payload = dict(event="sqlite_slow_checkpoint", format=1, thresholdUs=16000,
                       capacity=64, records=records)
        return b"sqlite_slow_checkpoint " + json.dumps({**payload, **fields}).encode("ascii")

    def test_valid_shapes_and_legacy_summary(self):
        self.assertIsNone(slow_checkpoint_summary([b"older host output"]))
        histogram = dict(count=0, sumUs=0, maxUs=0, buckets=[0] * (len(CHECKPOINT_BUCKETS_US) + 1))
        outcomes = dict.fromkeys(("complete", "incomplete", "busy", "error"), histogram)
        checkpoint = json.dumps(dict(
            event="sqlite_checkpoint_diagnostics", format=1, bucketUpperUs=list(CHECKPOINT_BUCKETS_US),
            metrics=dict(passive=outcomes, trim=outcomes, writerQueue=histogram, writerWork=histogram),
        )).encode("ascii")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "host.log"
            path.write_bytes(checkpoint)
            self.assertNotIn("recentSlowCheckpoint", checkpoint_summary(path, 0))
            rows = [self.sample] * 63 + [{**self.sample, "kind": "truncate", "result": "error"}]
            path.write_bytes(b"\n".join((checkpoint, self.line(rows))))
            self.assertEqual(checkpoint_summary(path, 0)["recentSlowCheckpoint"], rows)

    def test_hostile_records_cannot_extend_or_disguise_evidence(self):
        valid = self.line([self.sample])
        invalid = [
            [valid, valid], [b"sqlite_slow_checkpoint"], [valid + b" " * 12288],
            [valid.replace(b'"format": 1', b'"format": 0, "format": 1')],
            [self.line([], format=True)], [self.line([self.sample] * 65)],
            *([self.line([{**self.sample, **fields}])] for fields in (
                {"source": "private/path"}, {"durationUs": True}, {"durationUs": 15999},
                {"finishedAtUs": 2**64}, {"finishedAtUs": 19999}, {"kind": "truncate"},
                {"kind": []}, {"result": "private error data"},
            )),
            [self.line([self.sample, {**self.sample, "finishedAtUs": 39999}])],
        ]
        for lines in invalid:
            with self.assertRaisesRegex(Failure, "^invalid_slow_checkpoint_diagnostics$"):
                slow_checkpoint_summary(lines)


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


class StoppedReconciliation(unittest.TestCase):
    def test_provider_finishes_do_not_prove_durable_completion(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            path = root / "host.db"
            with sqlite3.connect(path) as db:
                db.executescript("""
                    CREATE TABLE operations(kind TEXT,key TEXT,resource_id TEXT);
                    CREATE TABLE queue(id TEXT,dispatch TEXT);
                    CREATE TABLE send_outcomes(message_id TEXT,agent_id TEXT,state TEXT);
                    CREATE TABLE timeline(agent_id TEXT, seq INTEGER, kind TEXT, data TEXT, retired_by INTEGER);
                    INSERT INTO operations VALUES
                        ('message','soak-send-0-0','secret-0'), ('message','soak-send-0-2','secret-2'),
                        ('message','soak-send-0-4','secret-4'), ('message','soak-send-0-5','secret-5');
                    INSERT INTO send_outcomes VALUES
                        ('secret-0','fixture-agent','completed'), ('secret-2','fixture-agent','completed'),
                        ('secret-4','fixture-agent','running'), ('secret-5','fixture-agent','failed');
                    INSERT INTO queue VALUES ('secret-4','started');
                """)
                for seq, number, outcome in ((1, 0, "completed"), (3, 2, "completed"),
                                              (5, 4, None), (6, 5, "failed"),
                                              (8, 6, "completed"), (10, 6, "completed")):
                    db.execute("INSERT INTO timeline VALUES ('fixture-agent', ?, 'user_message', ?, NULL)",
                               (seq, json.dumps({"text": f"soak 0 {number}", "private": "secret-content"})))
                    if outcome:
                        db.execute("INSERT INTO timeline VALUES ('fixture-agent', ?, ?, '{}', NULL)",
                                   (seq + 1, outcome))
                db.execute("INSERT INTO timeline VALUES ('fixture-agent', 12, 'user_message', ?, 13)",
                           (json.dumps({"text": "soak 0 7"}),))
            db.close()
            original = path.read_bytes()
            (root / "0.timings").write_bytes(b"".join(TURN_RECORD.pack(index, 1, 2)
                                                       for index in (0, 2, 2, 3, 4, 5, 6)))
            report = reconcile_stopped_turns(path, root, [2])
            self.assertEqual(report["status"], "complete")
            for key, expected in {
                "confirmedTurns": 2,
                "confirmedWithoutProvider": 1,
                "confirmedWithoutDurableCompletion": 1,
                "providerUnconfirmed": 5,
                "unconfirmedCompleted": 2,
                "unconfirmedOutstanding": 1,
                "unconfirmedTerminalFailure": 1,
                "unconfirmedUncertain": 1,
                "providerDuplicateRecords": 1,
                "durableDuplicateStarts": 1,
            }.items():
                self.assertEqual(report[key], expected, key)
            self.assertEqual(report["providerUnconfirmedOutcomes"],
                             dict(completed=2, outstanding=1, terminalFailure=1, uncertain=1))
            self.assertNotIn("secret", repr(report))
            self.assertNotIn("fixture-agent", repr(report))
            self.assertEqual(path.read_bytes(), original)

            # An older schema can still prove completion from a matched
            # non-retired user prompt and its terminal timeline row.
            with sqlite3.connect(path) as db:
                db.execute("DROP TABLE send_outcomes")
            db.close()
            older = reconcile_stopped_turns(path, root, [2])
            self.assertFalse(older["hasSendOutcomes"])
            self.assertEqual(older["unconfirmedCompleted"], 2)
            with patch("host_soak.RECONCILE_TURNS", 1):
                bounded = reconcile_stopped_turns(path, root, [2])
                self.assertEqual(bounded["status"], "partial")
                self.assertEqual(bounded["reason"], "row_limit")
                self.assertNotIn("confirmedWithoutDurableCompletion", bounded)


if __name__ == "__main__":
    unittest.main()
