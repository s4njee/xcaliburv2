#!/usr/bin/env python3
"""Exercise deployment through fake builders and a disposable SSH home."""
import json
import os
import pathlib
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = pathlib.Path(__file__).resolve().parent.parent
BINARY = pathlib.Path(os.environ.get('XSYNC_TEST_BINARY', REPO / 'build/xs')).resolve()


class DeployTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="xs deploy 'test ")
        self.addCleanup(temporary.cleanup)
        self.root = pathlib.Path(temporary.name)
        self.source = self.root / 'checkout with spaces'
        for directory in ('src', 'tools'):
            (self.source / directory).mkdir(parents=True)
        for name in ('CMakeLists.txt', 'src/main.cpp', 'tools/deploy.py', 'tools/release.Dockerfile'):
            shutil.copy2(REPO / name, self.source / name)
        self.home = self.root / 'remote home'
        self.home.mkdir()
        self.target = self.home / '.local/bin/xs'
        commands = self.root / 'commands'
        commands.mkdir()
        self.log = self.root / 'commands.jsonl'
        builder = '''import json,os,pathlib,shutil,sys
tool=pathlib.Path(sys.argv[0]).name
args=sys.argv[1:]
with open(os.environ['DEPLOY_TEST_LOG'],'a') as log: log.write(json.dumps([tool,*args])+'\\n')
if tool=='cmake' and '--build' in args:
 destination=pathlib.Path(args[1])/'xs'
 destination.parent.mkdir(parents=True,exist_ok=True)
 shutil.copy2(os.environ['DEPLOY_TEST_BINARY'],destination)
if tool=='docker':
 if args[0]=='build' and os.environ.get('DEPLOY_TEST_BUILD_FAIL'): sys.exit(7)
 if args[0]=='create': print('fixture-container')
 if args[0]=='cp': shutil.copy2(os.environ['DEPLOY_TEST_BINARY'],args[-1])
 if args[0]=='inspect': print(os.environ.get('DEPLOY_TEST_RUN_EXIT','0'))
'''
        for tool in ('docker', 'cmake'):
            script = commands / tool
            script.write_text('#!' + sys.executable + '\n' + builder)
            script.chmod(0o755)
        uname = commands / 'uname'
        uname.write_text('#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo "$DEPLOY_TEST_ARCH";; esac\n')
        uname.chmod(0o755)
        shell = self.root / 'mock ssh.py'
        shell.write_text('''import os,sys
os.environ['HOME']=os.environ['DEPLOY_TEST_HOME']
os.execv('/bin/sh',['sh','-c',sys.argv[-1]])
''')
        self.rsh = shlex.join([sys.executable, str(shell)])
        self.env = {key: value for key, value in os.environ.items() if not key.startswith('XSYNC_')}
        self.env.update(HOME=str(self.home), XSYNC_CONFIG='', RSYNC_RSH=self.rsh,
                        PATH=str(commands) + ':' + os.environ['PATH'], DEPLOY_TEST_HOME=str(self.home),
                        DEPLOY_TEST_BINARY=str(BINARY), DEPLOY_TEST_ARCH='x86_64',
                        DEPLOY_TEST_LOG=str(self.log))

    def deploy(self, *args, cwd=None):
        return subprocess.run([str(BINARY), '--deploy', 'user@fixture', *args],
                              cwd=cwd or self.source, env=self.env, capture_output=True, timeout=20)

    def commands(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def test_builds_only_target_and_installs_new_bytes(self):
        for arch, release in (('x86_64', 'amd64'), ('aarch64', 'arm64')):
            with self.subTest(arch=arch):
                self.env['DEPLOY_TEST_ARCH'] = arch
                self.log.unlink(missing_ok=True)
                result = self.deploy('-e', self.rsh)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(('Installed xs-linux-' + release).encode(), result.stdout)
                self.assertEqual(self.target.read_bytes(), BINARY.read_bytes())
                builds = [args for args in self.commands() if args[:2] == ['docker', 'build']]
                self.assertEqual(len(builds), 1)
                self.assertIn('linux/' + release, builds[0])
                self.assertTrue(any(args[:2] == ['docker', 'rm'] for args in self.commands()))
                self.assertEqual(list(self.target.parent.glob('.xs-install.*')), [])

    def test_build_or_standalone_failure_preserves_installed_binary(self):
        self.target.parent.mkdir(parents=True)
        previous = '#!/bin/sh\necho "xs  version 0.0.1  protocol version 3"\n'
        self.target.write_text(previous)
        self.target.chmod(0o755)
        # Stale artifacts must never be selected after a failed build.
        (self.source / 'dist').mkdir()
        shutil.copy2(BINARY, self.source / 'dist/xs-linux-amd64')
        for setting, value in (('DEPLOY_TEST_BUILD_FAIL', '1'), ('DEPLOY_TEST_RUN_EXIT', '8')):
            with self.subTest(setting=setting):
                self.env[setting] = value
                result = self.deploy()
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.target.read_text(), previous)
                del self.env[setting]

    def test_version_guard_before_build_and_explicit_force(self):
        self.target.parent.mkdir(parents=True)
        self.target.write_text('#!/bin/sh\necho "xs  version 99.0.0  protocol version 3"\n')
        self.target.chmod(0o755)
        result = self.deploy()
        self.assertEqual(result.returncode, 4, result.stderr)
        self.assertIn(b'--force', result.stderr)
        self.assertEqual(self.commands(), [])
        result = self.deploy('--force')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.target.read_bytes(), BINARY.read_bytes())

    def test_source_root_and_invalid_combinations(self):
        for args, cwd in (((), self.root), (('src/', 'dest/'), None),
                          (('--install', 'fixture'), None), (('--server',), None),
                          (('--dry-run',), None), (('--deploy=',), None),
                          (('--deploy=-option',), None), (('--unsupported-option',), None)):
            with self.subTest(args=args, cwd=cwd):
                result = self.deploy(*args, cwd=cwd)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertNotIn(b'falling back', result.stderr)
                self.assertFalse(self.target.exists())
                self.assertEqual(self.commands(), [])

    def test_deploy_forbidden_in_personal_defaults(self):
        self.env['XSYNC_OPTS'] = '--deploy user@fixture'
        result = subprocess.run([str(BINARY), 'src/', 'dest/'], cwd=self.source,
                                env=self.env, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(b'--deploy cannot be used in XSYNC_OPTS', result.stderr)
        self.assertEqual(self.commands(), [])


if __name__ == '__main__':
    unittest.main()
