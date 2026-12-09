#!/usr/bin/env python3
"""Adversarial streams and delayed prompts for the public app reference client."""
import os
import pathlib
import sys
import tempfile
import threading
import time
import unittest

from app_test import BINARY, ROOT, endpoint

sys.path.insert(0, str(ROOT / 'tools'))
from app_client import AppClient, prepare_move


ENGINE = r"""
import json, sys, time

def event(seq, ident, kind, **fields):
    print(json.dumps(dict(schema='1', seq=str(seq), id=ident, type=kind, **fields)), flush=True)

hello = json.loads(sys.stdin.readline())
mode = __MODE__
if mode == 'wrong_hello':
    event(1, 'different', 'capabilities')
    sys.exit(0)
if mode == 'duplicate':
    print('{"schema":"1","id":"hello","seq":"1","type":"other","type":"capabilities"}', flush=True)
    sys.exit(0)
event(1, hello['id'], 'capabilities')

if mode == 'slow_frame':
    for byte in json.dumps(dict(schema='1', seq='2', id='example', type='started')) + '\n':
        print(byte, end='', flush=True)
        time.sleep(.02)
    sys.exit(0)

if mode == 'no_read':
    time.sleep(2)
    sys.exit(0)

request = json.loads(sys.stdin.readline())
ident = request['id']
if mode == 'no_cancel_result':
    control = json.loads(sys.stdin.readline())
    event(2, control['id'], 'cancel_ack', job_id=ident, accepted=True)
    sys.stdin.read()
    sys.exit(0)
if mode == 'foreign_result':
    event(2, 'another-job', 'result', status='success', code='0')
    sys.exit(0)
if mode == 'exit_mismatch':
    event(2, ident, 'result', status='success', code='0')
    sys.exit(8)
if mode == 'old_sequence':
    event(1, ident, 'result', status='success', code='0')
    sys.exit(0)

event(2, ident, 'auth_prompt', prompt_id='auth-1', message='credential')
control = json.loads(sys.stdin.readline())
if control.get('op') != 'cancel' or control.get('job_id') != ident:
    sys.exit(7)
event(3, control['id'], 'cancel_ack', job_id=ident, accepted=True)
event(4, ident, 'result', status='cancellation', code='20')
sys.exit(20)
"""


class AppClientContractTests(unittest.TestCase):
    def fixture(self, scenario):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        script = pathlib.Path(temp.name) / 'engine'
        script.write_text(f'#!{sys.executable}\n' + ENGINE.replace('__MODE__', repr(scenario)))
        script.chmod(0o700)
        return script

    def client(self, binary):
        client = AppClient(binary)
        self.addCleanup(client.close)
        return client

    def test_requires_an_unambiguous_hello_for_the_requested_id(self):
        with self.assertRaisesRegex(RuntimeError, 'negotiate schema'):
            AppClient(self.fixture('wrong_hello'))
        with self.assertRaisesRegex(RuntimeError, 'invalid app event'):
            AppClient(self.fixture('duplicate'))

    def test_local_probe_does_not_wait_for_a_result_or_consume_the_job(self):
        client = self.client(BINARY)
        events = list(client.run({'id': 'probe-again', 'op': 'probe', 'endpoint': endpoint('/')}))
        self.assertEqual([e['type'] for e in events], ['capabilities'])
        self.assertIsNone(client.process.poll())
        events = list(client.run({'id': 'browse-root', 'op': 'lstat', 'endpoint': endpoint('/')}))
        self.assertEqual(events[-1]['status'], 'success')
        self.assertEqual(events[-1]['id'], 'browse-root')

    def test_rejects_foreign_out_of_order_and_unconfirmed_success(self):
        for scenario in ('foreign_result', 'old_sequence', 'exit_mismatch'):
            with self.subTest(scenario=scenario):
                client = self.client(self.fixture(scenario))
                events = []
                with self.assertRaises(RuntimeError):
                    for event in client.run({'id': 'launch', 'op': 'list'}):
                        events.append(event)
                self.assertFalse(any(e['type'] == 'result' for e in events))

    def test_partial_event_traffic_does_not_extend_the_receive_deadline(self):
        client = self.client(self.fixture('slow_frame'))
        start = time.monotonic()
        self.assertIsNone(client.receive(timeout=.08))
        self.assertLess(time.monotonic() - start, .5)
        self.assertEqual(client.receive(timeout=3)['type'], 'started')

    def test_cancellation_does_not_wait_for_a_blocked_auth_callback(self):
        client = self.client(self.fixture('slow_prompt'))
        entered, release = threading.Event(), threading.Event()
        try:
            def prompt(_):
                entered.set()
                release.wait(3)
                return 'late answer'

            start = time.monotonic()
            events = list(client.run({'id': 'connect', 'op': 'list'}, cancel_after=.3, prompt_handler=prompt))
            self.assertTrue(entered.is_set())
            self.assertLess(time.monotonic() - start, 1.5)
            self.assertEqual([e['type'] for e in events], ['auth_prompt', 'cancel_ack', 'result'])
            self.assertEqual(events[-1]['status'], 'cancellation')
        finally:
            release.set()

    def test_stalled_input_and_cancellation_result_have_deadlines(self):
        client = self.client(self.fixture('no_read'))
        client.WRITE_TIMEOUT = .1
        with self.assertRaisesRegex(RuntimeError, 'stopped reading'):
            client.send({'id': 'job', 'op': 'list', 'padding': 'x' * 500_000})
        client = self.client(self.fixture('no_cancel_result'))
        client.CANCEL_RESULT_TIMEOUT = .1
        with self.assertRaisesRegex(RuntimeError, 'did not confirm'):
            list(client.run({'id': 'job', 'op': 'list'}, cancel_after=.1))

    def test_remote_move_builder_requires_frontend_capability_before_probe(self):
        selected = {'kind': 'ssh', 'path': {'bytes_hex': '2f736f75726365'},
                    'connection': {'host': 'example.invalid'}}
        destination = {**selected, 'path': {'bytes_hex': '2f746172676574'}}
        request = {'id': 'job', 'sources': [{'endpoint': selected, 'mode': 'entry'}],
                   'destination': destination}
        with self.assertRaisesRegex(RuntimeError, 'local engine does not support'):
            prepare_move(self.fixture('old_frontend'), request)


if __name__ == '__main__':
    unittest.main()
