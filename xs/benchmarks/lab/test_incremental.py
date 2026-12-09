"""Correctness checks for the stale-backup workload, independent of timed tools."""
import hashlib
import json
import pathlib
import shutil
import tempfile
import unittest
from unittest.mock import patch

import corpus
import plan
import preflight
import probe


class IncrementalWorkload(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        self.source = self.root / 'source'
        self.source.mkdir()
        for i in range(1000):
            p = self.source / f'f{i:04}.txt'
            p.write_bytes((f'file {i}\n' * 700).encode())
        self.entries = corpus.scan(self.source, hashes=True, workers=1)
        self.manifest = self.root / 'fixture.manifest.json'
        self.manifest.write_text(json.dumps({'digest': corpus.digest_of(self.entries),
                                            'quick_digest': corpus.digest_of(self.entries, False)}))
        (self.root / 'fixture.files.jsonl').write_text(''.join(json.dumps(e) + '\n' for e in self.entries))
        self.work = self.root / 'work' / 'run'
        self.work.mkdir(parents=True)

    def stale(self, name, fraction=100, seed='block0'):
        dest = self.work / name
        shutil.copytree(self.source, dest)
        record = self.work / (name + '.json')
        summary = corpus.stale_files(dest, self.manifest, fraction, seed, self.work, record)
        return dest, record, summary

    def test_exact_nested_change_rates_and_identical_arms(self):
        sets = []
        for rate, count in [(10, 1), (100, 10), (1000, 100)]:
            dest, record, summary = self.stale(str(rate), rate)
            self.assertEqual(summary['changed_files'], count)
            self.assertFalse(corpus.verify_changes(dest, record))
            sets.append({e['path'] for e in json.loads(record.read_text())['files']})
        self.assertLess(sets[0], sets[1])
        self.assertLess(sets[1], sets[2])
        _, repeat, _ = self.stale('other-arm')
        self.assertEqual({e['path'] for e in json.loads(repeat.read_text())['files']}, sets[1])
        self.assertTrue(corpus.verify(self.source, self.manifest, False, 1)[0], 'shared source must stay unchanged')

    def test_restored_metadata_cannot_hide_incorrect_content(self):
        dest, record, summary = self.stale('backup')
        self.assertEqual(summary['edited_bytes'], summary['changed_files'] * 4096)
        for e in json.loads(record.read_text())['files']:
            original = self.source / e['path']
            # Matching size and mtime alone must not pass the edited-content check.
            shutil.copystat(original, dest / e['path'])
        self.assertTrue(corpus.verify(dest, self.manifest, True, 1)[0])
        self.assertFalse(corpus.verify_changes(dest, record))
        for e in json.loads(record.read_text())['files']:
            shutil.copy2(self.source / e['path'], dest / e['path'])
        self.assertTrue(corpus.verify_changes(dest, record))
        self.assertTrue(corpus.verify(dest, self.manifest, False, 1)[0])

    def test_source_and_symlink_escapes_are_rejected_before_writes(self):
        before = hashlib.sha256((self.source / 'f0000.txt').read_bytes()).hexdigest()
        with self.assertRaises(ValueError):
            corpus.stale_files(self.source, self.manifest, 100, 'x', self.work, self.work / 'bad.json')
        dest = self.work / 'escaped'
        dest.mkdir()
        for e in self.entries:
            (dest / e['path']).symlink_to(self.source / e['path'])
        with self.assertRaises(ValueError):
            corpus.stale_files(dest, self.manifest, 100, 'x', self.work, self.work / 'bad.json')
        self.assertEqual(hashlib.sha256((self.source / 'f0000.txt').read_bytes()).hexdigest(), before)

    def test_all_update_scenarios_expand_and_budget_resets(self):
        config = preflight.load(pathlib.Path(__file__).with_name('hosts.toml'))
        cells = plan.cells_of({'matrix': {'link': 'lan', 'corpus': ['small-flat'],
            'scenario': ['update-0p1pct', 'update-1pct', 'update-10pct'],
            'direction': ['neo>freya', 'freya>neo']}}, config)
        self.assertEqual(len(cells), 6)
        self.assertEqual({c['scenario'] for c in cells}, set(plan.SCENARIOS) - {'fresh', 'noop'})
        spec = {'id': 'update-test', 'sha256': 'x', 'kind': 'screening', 'hypothesis': 'x',
                'primary': 'durable_s', 'control': 'a', 'blocks': 2,
                'arms': {'a': {'tool': 'rsync'}, 'b': {'tool': 'rsync'}},
                'matrix': {'link': 'lan', 'corpus': ['small-flat'],
                           'scenario': ['update-0p1pct', 'update-1pct', 'update-10pct'],
                           'direction': ['neo>freya', 'freya>neo']}}
        pins = json.loads(pathlib.Path(__file__).with_name('corpora.json').read_text())
        made = plan.make_plan(spec, config, pins, 1, 'update-test')
        size = pins['small-flat:full']['bytes']
        self.assertEqual(made['writes'], {'neo': size * 30, 'freya': size * 30})

    def test_fixed_address_proof_preserves_named_host_key_verification(self):
        with patch.object(probe, 'run', return_value=(1, '', 'test failure')) as run:
            probe.route('127.0.0.1', 'u@127.0.0.1', 0, 'neo.local')
        ssh = run.call_args_list[0].args[0]
        self.assertIn('-oHostKeyAlias=neo.local', ssh)
        self.assertIn('u@127.0.0.1', ssh)
        self.assertNotIn('-oStrictHostKeyChecking=no', ssh)


if __name__ == '__main__':
    unittest.main()
