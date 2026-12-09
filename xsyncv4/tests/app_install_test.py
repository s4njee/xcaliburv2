#!/usr/bin/env python3
"""Headless app installer tests with an isolated loopback OpenSSH daemon and HOME."""
import copy
import getpass
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get('XSYNC_TEST_BINARY', ROOT / 'build/xs')).absolute()
sys.path.insert(0, str(ROOT / 'tools'))
from app_client import AppClient, endpoint, helper_install_request


class HelperInstallTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory(prefix='xs-app-bootstrap-')
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name).resolve()
        cls.home = cls.root / "managed home 'test"
        cls.home.mkdir()
        cls.target = cls.home / '.local/bin/xs'
        cls.key, host_key = cls.root / 'identity', cls.root / 'host'
        for key in (cls.key, host_key):
            subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', key], check=True)
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        host = '[127.0.0.1]:' + str(port)
        known = cls.root / 'known_hosts'
        known.write_text(host + ' ' + host_key.with_suffix('.pub').read_text())
        wrapper = cls.root / 'force-command'
        wrapper.write_text('#!/bin/sh\nexport HOME=' + shlex.quote(str(cls.home)) +
                           '\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n')
        wrapper.chmod(0o700)
        options = cls.root / 'sshd.conf'
        options.write_text(f'''Port {port}
ListenAddress 127.0.0.1
HostKey {host_key}
PidFile {cls.root / 'sshd.pid'}
AuthorizedKeysFile {cls.key.with_suffix('.pub')}
StrictModes no
UsePAM yes
PermitRootLogin yes
PasswordAuthentication no
KbdInteractiveAuthentication no
AllowUsers {getpass.getuser()}
ForceCommand {wrapper}
''')
        sshd = shutil.which('sshd') or '/usr/sbin/sshd'
        elevated = os.name == 'posix' and os.geteuid() != 0 and os.environ.get('XSYNC_INSTALL_TEST_SUDO') == '1'
        prefix = ['sudo', '-n'] if elevated else []
        log = cls.root / 'sshd.log'
        with log.open('wb') as output:
            daemon = subprocess.Popen([*prefix, sshd, '-D', '-e', '-f', options], stdout=output, stderr=output)
        def stop():
            if daemon.poll() is None:
                if elevated:
                    pid = cls.root / 'sshd.pid'
                    if pid.exists():
                        subprocess.run([*prefix, 'kill', '-TERM', pid.read_text().strip()], check=False)
                daemon.terminate()
                daemon.wait(timeout=7)
        cls.addClassCleanup(stop)
        config = cls.root / 'client.config'
        config.write_text('Host *\n  IdentitiesOnly yes\n  PreferredAuthentications publickey\n')
        cls.connection = {'host':'127.0.0.1', 'port': str(port), 'user':getpass.getuser(),
                          'identity_file': str(cls.key), 'known_hosts_file': str(known),
                          'config_file': str(config), 'helper_path':'/uninstalled/xs'}
        direct = ['ssh', '-oBatchMode=yes','-oStrictHostKeyChecking=yes','-oUserKnownHostsFile='+str(known),
                  '-i', str(cls.key), '-p', str(port), '127.0.0.1', 'true']
        for _ in range(50):
            if daemon.poll() is not None:
                raise RuntimeError(log.read_text())
            status = subprocess.run(direct, capture_output=True, timeout=3)
            if status.returncode == 0:
                break
            time.sleep(.1)
        else:
            raise RuntimeError(log.read_text()+'\n'+status.stderr.decode())
        cls.version = subprocess.check_output([BINARY, '--version'], text=True).split()[2]
        cls.scope = {'kind':'ssh', 'connection':cls.connection}

    def setUp(self):
        shutil.rmtree(self.home / '.local', ignore_errors=True)

    def run_job(self, op, **fields):
        request = {'id': 'helper', 'op': op, 'endpoint': self.scope, **fields}
        client = AppClient(BINARY)
        try:
            self.assertEqual(client.capabilities['helper_lifecycle'], '1')
            return list(client.run(request))
        finally:
            client.close()

    def observe(self):
        events = self.run_job('helper_inspect')
        self.assertEqual(events[-1]['status'], 'success', events)
        return next(e for e in events if e['type'] == 'helper_observation')

    def artifact_request(self, observation, path=BINARY, version=None):
        body = Path(path).read_bytes()
        return {'confirm':True, 'expected':{'sha256':observation['sha256'], 'path':observation['path']},
                'artifact':{'name':observation['artifact'], 'version':version or self.version,
                            'path':endpoint(path)['path'], 'bytes':str(len(body)),
                            'sha256':hashlib.sha256(body).hexdigest()}}

    def old_helper(self, version='0.0.1'):
        self.target.parent.mkdir(parents=True, exist_ok=True)
        self.target.write_text('#!/bin/sh\nprintf "xs  version %s  protocol version 3\\n" ' + version + '\n')
        self.target.chmod(0o755)
        return self.target.read_bytes()

    def test_install_then_native_browse_and_upgrade_legacy_helper(self):
        for upgrade in (False, True):
            with self.subTest(upgrade=upgrade):
                if upgrade:
                    self.old_helper()
                observation = self.observe()
                self.assertEqual(observation['state'], 'installed' if upgrade else 'missing')
                self.assertEqual(observation['path'], endpoint(self.target)['path'])
                if not upgrade:
                    self.assertFalse(self.target.parent.exists(), 'read-only inspection created the target')
                events = self.run_job('helper_install', **self.artifact_request(observation))
                self.assertEqual(events[-1]['status'], 'success', events)
                types = {e['type'] for e in events}
                self.assertTrue({'helper_progress','helper_verified','helper_installed'}.issubset(types), events)
                self.assertEqual(self.target.read_bytes(), BINARY.read_bytes())
                self.assertEqual(list(self.target.parent.glob('.xs-*')), [])
                client = AppClient(BINARY)
                try:
                    installed = dict(self.connection, helper_path=str(self.target))
                    entries = list(client.run({'id':'browse','op':'list','endpoint':
                        {'kind':'ssh','path':endpoint(self.home)['path'],'connection':installed}}))
                    self.assertEqual(entries[-1]['status'], 'success', entries)
                finally:
                    client.close()

    def test_decline_mismatch_downgrade_and_stale_observation_preserve_old_binary(self):
        old = self.old_helper()
        observation = self.observe()
        request = self.artifact_request(observation)
        variants = {
            'confirmation': {'confirm':False},
            'digest': {'artifact':{**request['artifact'], 'sha256':'0'*64}},
            'stale': {'expected':{**request['expected'], 'sha256':'1'*64}},
            'wrong-platform': {'artifact':{**request['artifact'], 'name':
                'xs-darwin-universal' if observation['artifact'] != 'xs-darwin-universal' else 'xs-linux-amd64'}},
            'downgrade': {'artifact':{**request['artifact'], 'version':'0.0.0'}},
        }
        for name, changed in variants.items():
            with self.subTest(name=name):
                events = self.run_job('helper_install', **{**request, **changed})
                self.assertEqual(events[-1]['status'], 'failure', events)
                self.assertFalse(any(e['type'] == 'helper_installed' for e in events), events)
                self.assertEqual(self.target.read_bytes(), old)
                self.assertEqual(list(self.target.parent.glob('.xs-*')), [])
        self.target.unlink()
        self.target.symlink_to(BINARY)
        self.assertEqual(self.run_job('helper_inspect')[-1]['status'], 'failure')
        self.assertTrue(self.target.is_symlink())

    def test_cancel_during_staged_probe_preserves_old_helper(self):
        old = self.old_helper()
        candidate = self.root / 'slow-artifact'
        candidate.write_text('#!/bin/sh\nif [ "$1" = --version ]; then printf "xs  version ' +
                             self.version + '\\n"; else sleep 4; fi\n')
        observation = self.observe()
        request = {'id':'cancel-install','op':'helper_install','endpoint':self.scope,
                   **self.artifact_request(observation, candidate)}
        client = AppClient(BINARY)
        try:
            events = []
            for event in client.run(request, cancel_after=2):
                events.append(event)
            self.assertTrue(any(e['type'] == 'helper_progress' for e in events), events)
            self.assertEqual(events[-1]['status'], 'cancellation', events)
            self.assertEqual(self.target.read_bytes(), old)
            deadline = time.monotonic()+6
            while list(self.target.parent.glob('.xs-*')) and time.monotonic() < deadline:
                time.sleep(.05)
            self.assertEqual(list(self.target.parent.glob('.xs-*')), [])
        finally:
            client.close()

    def test_reference_client_verifies_pinned_manifest_and_reprobes(self):
        observation = self.observe()
        with tempfile.TemporaryDirectory(dir=self.root) as location:
            path = Path(location)
            release = path / observation['artifact']
            shutil.copy2(BINARY, release)
            fields = self.artifact_request(observation)['artifact']
            manifest = path / 'manifest.json'
            manifest.write_text(json.dumps({observation['artifact']: {'sha256':fields['sha256'], 'bytes':int(fields['bytes'])}}))
            profile = path / 'profile.json'
            profile.write_text(json.dumps(self.connection))
            result = subprocess.run([sys.executable, ROOT/'tools/app_client.py', '--binary', BINARY,
                                     '--ssh-profile', profile, 'helper-install', '--manifest', manifest,
                                     '--version', self.version, '--confirm'], capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout+result.stderr)
            events = [json.loads(line) for line in result.stdout.splitlines()]
            self.assertTrue(any(e['type'] == 'helper_installed' for e in events), events)
            self.assertEqual((events[-1]['id'], events[-1]['status']), ('helper-reprobe','success'))
            release.write_bytes(b'different bytes')
            with self.assertRaisesRegex(ValueError, 'trusted release manifest'):
                helper_install_request('install', self.connection, observation, manifest, self.version)


if __name__ == '__main__':
    unittest.main()
