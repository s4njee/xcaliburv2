#!/usr/bin/env python3
"""Check the lab's probes, preflight verdicts and the helper's argument guard."""
import copy
import datetime
import json
import math
import os
import pathlib
import signal
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
import unittest.mock

import agent
import analyze
import conduct
import corpus
import crypto_refresh
import plan
import planner
import preflight
import probe
import report
import runner
import stage

HERE = pathlib.Path(__file__).resolve().parent
HELPER = HERE / 'xsbench-helper'
GOLDEN_DRAWS = (21844, 260, 5364032292144503359)

HOSTS = {'neo': {'ssh': 'u@neo.local', 'name': 'neo.local', 'hostname': 'neo', 'root': '/bench',
                 'root_fstype': 'ext4', 'helper': True},
         'freya': {'ssh': 'u@freya.local', 'name': 'freya.local', 'hostname': 'freya', 'root': '/mnt/nvme/x',
                   'root_fstype': 'ext4', 'helper': True}}
LINK = {'hosts': ['neo', 'freya'], 'medium': 'wired', 'min_speed_mbps': 1000, 'max_rtt_ms': 2.0,
        'interface': {'neo': 'eth0', 'freya': 'enp10s0'}}
ROUTE = {'hostname': 'neo', 'peer': 'freya.local', 'resolved': ['192.168.1.156'], 'address': '192.168.1.156',
         'ssh': {'target': 'u@freya.local', 'ok': True, 'client_ip': '192.168.1.219', 'client_port': 4,
                 'server_ip': '192.168.1.156', 'server_port': 22, 'peer_hostname': 'freya'},
         'dev': 'eth0', 'source': '192.168.1.219',
         'interface': {'name': 'eth0', 'operstate': 'up', 'speed_mbps': 1000, 'mtu': 1500, 'medium': 'wired'},
         'interface_addresses': ['192.168.1.219'], 'qdisc': 'qdisc fq_codel 0: root refcnt 2',
         'ping': {'loss_pct': 0.0, 'rtt_avg_ms': 0.36}}
NOW = datetime.datetime(2026, 10, 11, 22, 0, tzinfo=datetime.timezone.utc)
INVENTORY = {'utc': '2026-10-11T22:00:00.500+00:00', 'hostname': 'neo', 'system': 'Linux',
             'tools': {'rsync': '/usr/bin/rsync', 'ip': '/usr/bin/ip', 'tc': '/usr/sbin/tc',
                       'ping': '/usr/bin/ping', 'findmnt': '/usr/bin/findmnt'},
             'paths': [{'path': '/bench', 'exists': True, 'writable': True, 'fstype': 'ext4'}],
             'helper': {'installed': True, 'sha256': preflight.helper_sha256(), 'sudo': True,
                        'status': {'config': 'ok', 'netem': 'off', 'netem_timer': 'off', 'governor_saved': 'no'}}}


def route(**changes):
    report = copy.deepcopy(ROUTE)
    for key, value in changes.items():
        if isinstance(value, dict):
            report[key].update(value)
        else:
            report[key] = value
    return report


def inventory(**changes):
    report = copy.deepcopy(INVENTORY)
    report.update(changes)
    return report


class CryptoRefresh(unittest.TestCase):
    TRACE = '''debug1: Remote protocol version 2.0, remote software version OpenSSH_9.9 jump
debug1: kex: algorithm: curve25519-sha256
debug1: Remote protocol version 2.0, remote software version OpenSSH_10.0p2 Debian-7+deb13u4
debug1: kex: algorithm: mlkem768x25519-sha256
debug1: kex: host key algorithm: ssh-ed25519
debug1: kex: server->client cipher: aes128-gcm@openssh.com MAC: <implicit> compression: none
debug1: kex: client->server cipher: chacha20-poly1305@openssh.com MAC: <implicit> compression: none
'''

    def test_uses_the_target_negotiation_and_fresh_connection(self):
        reply = 'neo\nLinux\n6.18.50\nPRETTY_NAME="Debian GNU/Linux 13 (trixie)"\n'
        with unittest.mock.patch.object(crypto_refresh.subprocess, 'run', return_value=
                                        subprocess.CompletedProcess([], 0, reply, self.TRACE)) as ssh:
            observed = crypto_refresh.observe(HOSTS['neo'])
        self.assertEqual(observed['server_ssh'], 'OpenSSH_10.0p2 Debian-7+deb13u4')
        self.assertEqual(observed['key_exchange'], 'mlkem768x25519-sha256')
        self.assertEqual(observed['cipher_to_server'], 'chacha20-poly1305@openssh.com')
        self.assertEqual(observed['cipher_from_server'], 'aes128-gcm@openssh.com')
        self.assertEqual(observed['os'], 'Debian GNU/Linux 13 (trixie)')
        for setting in ('-oStrictHostKeyChecking=yes', '-oUpdateHostKeys=no', '-oControlPath=none'):
            self.assertIn(setting, ssh.call_args.args[0])

    def test_labels_an_authentication_failure_and_rejects_the_wrong_peer(self):
        failed = subprocess.CompletedProcess([], 255, '', self.TRACE + 'u@neo.local: Permission denied (publickey).\n')
        wrong_peer = subprocess.CompletedProcess([], 0, 'orion\nLinux\n6.18.50\n', self.TRACE)
        with unittest.mock.patch.object(crypto_refresh.subprocess, 'run', side_effect=[failed, wrong_peer]):
            self.assertEqual(crypto_refresh.observe(HOSTS['neo']), {'error': 'u@neo.local: Permission denied (publickey).'})
            self.assertEqual(crypto_refresh.observe(HOSTS['neo']), {'error': 'expected neo, got orion'})

    def test_incomplete_target_negotiation_is_not_filled_in_from_the_jump_host(self):
        target_cipher = 'debug1: kex: client->server cipher: chacha20-poly1305@openssh.com MAC: <implicit> compression: none\n'
        trace = self.TRACE.replace(target_cipher, '')
        jump_exchange = 'debug1: kex: algorithm: curve25519-sha256\n'
        trace = trace.replace(jump_exchange, jump_exchange + target_cipher)
        result = subprocess.CompletedProcess([], 0, 'neo\nLinux\n6.18.50\n', trace)
        with unittest.mock.patch.object(crypto_refresh.subprocess, 'run', return_value=result):
            self.assertEqual(crypto_refresh.observe(HOSTS['neo']), {'error': 'SSH did not report cipher_to_server'})

    def test_compares_os_and_ssh_versions_from_successful_observations(self):
        before = {'neo': {'os': 'Debian 12', 'kernel': '6.12', 'server_ssh': 'OpenSSH_9.2'},
                  'mac': {'error': 'no route'}}
        current = {'neo': {'os': 'Debian 13', 'kernel': '6.12', 'server_ssh': 'OpenSSH_10.0'},
                   'mac': {'os': 'macOS'}}
        crypto_refresh.compare_versions(current, before)
        self.assertEqual(set(current['neo']['version_changes']), {'os', 'server_ssh'})
        self.assertNotIn('version_changes', current['mac'])


class RouteVerdicts(unittest.TestCase):
    def problems(self, report, link=LINK):
        return preflight.check_route('lan', link, 'neo', 'freya', HOSTS, report)

    def test_declared_path_passes(self):
        self.assertEqual(self.problems(route()), [])

    def test_host_reported_speed_floor_does_not_relax_the_peer(self):
        link = dict(LINK, min_speed_mbps=10000, min_speed_mbps_by_host={'neo': 4000})
        self.assertEqual(self.problems(route(interface={'speed_mbps': 4294}), link), [])
        self.assertTrue(any('below 4000' in p for p in
                            self.problems(route(interface={'speed_mbps': 2500}), link)))
        peer = dict(link, min_speed_mbps_by_host={'freya': 4000})
        self.assertTrue(any('below 10000' in p for p in
                            self.problems(route(interface={'speed_mbps': 4294}), peer)))

    def test_wrong_interface_fails(self):
        link = dict(LINK, interface={'neo': 'wlan0', 'freya': 'enp10s0'})
        self.assertIn('lan neo->freya: traffic leaves by eth0, declared wlan0', self.problems(route(), link))

    def test_undeclared_interface_fails(self):
        link = dict(LINK, interface={'freya': 'enp10s0'})
        self.assertTrue(any('no interface is declared for neo' in p for p in self.problems(route(), link)))

    def test_wireless_interface_on_wired_link_fails(self):
        problems = self.problems(route(dev='wlan0', interface={'name': 'wlan0', 'medium': 'wireless',
                                                               'speed_mbps': None}))
        self.assertTrue(any('wlan0 is wireless, the link is declared wired' in p for p in problems))

    def test_mesh_link_accepts_either_medium(self):
        link = dict(LINK, medium='mesh', min_speed_mbps=0, max_rtt_ms=0, interface={'neo': 'wlan0'})
        report = route(dev='wlan0', interface={'name': 'wlan0', 'medium': 'wireless', 'speed_mbps': None})
        self.assertEqual(self.problems(report, link), [])

    def test_stale_address_reaching_another_host_fails(self):
        problems = self.problems(route(ssh={'peer_hostname': 'mars'}))
        self.assertIn('lan neo->freya: reached a host called mars, expected freya', problems)

    def test_ssh_failure_fails(self):
        problems = self.problems(route(ssh={'ok': False, 'error': 'Permission denied (publickey).'}))
        self.assertTrue(any('neo cannot SSH to freya: Permission denied' in p for p in problems))

    def test_connection_from_another_interface_fails(self):
        problems = self.problems(route(ssh={'client_ip': '10.0.0.7'}))
        self.assertTrue(any('10.0.0.7, which is not on eth0' in p for p in problems))

    def test_degraded_link_fails(self):
        self.assertTrue(any('negotiated 100 Mb/s' in p for p in self.problems(route(interface={'speed_mbps': 100}))))
        self.assertTrue(any('round trip averages 5.3 ms' in p for p in self.problems(route(ping={'rtt_avg_ms': 5.3}))))
        self.assertTrue(any('pings were lost' in p for p in self.problems(route(ping={'loss_pct': 10.0}))))

    def test_leftover_netem_fails(self):
        problems = self.problems(route(qdisc='qdisc netem 8001: root refcnt 2 limit 100000 delay 20ms'))
        self.assertTrue(any('netem qdisc' in p for p in problems))

    def test_probe_error_is_the_only_problem(self):
        self.assertEqual(self.problems({'error': 'cannot resolve freya.local'}),
                         ['lan neo->freya: cannot resolve freya.local'])


class InventoryVerdicts(unittest.TestCase):
    def problems(self, report, host=HOSTS['neo']):
        return preflight.check_inventory('neo', host, report, NOW)

    def test_ready_host_passes(self):
        self.assertEqual(self.problems(inventory()), [])

    def test_wrong_host_fails(self):
        self.assertTrue(any('called orion, expected neo' in p for p in self.problems(inventory(hostname='orion'))))

    def test_clock_skew_fails(self):
        problems = self.problems(inventory(utc='2026-10-11T22:00:09+00:00'))
        self.assertTrue(any('clock differs from the controller by 9.0 s' in p for p in problems))

    def test_root_must_exist_be_writable_and_on_the_declared_filesystem(self):
        for path, expected in (({'exists': False}, 'does not exist'), ({'writable': False}, 'not writable'),
                               ({'fstype': 'zfs'}, 'is on zfs, expected ext4')):
            report = inventory(paths=[dict(INVENTORY['paths'][0], **path)])
            self.assertTrue(any(expected in p for p in self.problems(report)), expected)
        self.assertTrue(any('no benchmark root' in p for p in self.problems(inventory(), dict(HOSTS['neo'], root=''))))

    def test_helper_states_fail(self):
        cases = (({'installed': False}, 'is not installed'),
                 ({'sha256': 'stale'}, 'differs from benchmarks/lab/xsbench-helper'),
                 ({'sudo': False, 'error': 'a password is required'}, 'a password is required'),
                 ({'status': {'config': '/etc/xsbench-helper.conf is missing'}}, 'is missing'),
                 ({'status': dict(INVENTORY['helper']['status'], netem='on')}, 'netem qdisc or its timer'),
                 ({'status': dict(INVENTORY['helper']['status'], governor_saved='yes')}, 'left the governor'))
        for change, expected in cases:
            report = inventory(helper=dict(INVENTORY['helper'], **change))
            self.assertTrue(any(expected in p for p in self.problems(report)), expected)

    def test_filesystem_still_initialising_fails(self):
        problems = self.problems(inventory(ext4_lazy_init=True))
        self.assertTrue(any('still being initialised' in p for p in problems))

    def test_missing_tool_fails(self):
        report = inventory(tools=dict(INVENTORY['tools'], tc=None))
        self.assertIn('neo: tc is not installed', self.problems(report))

    def test_unreachable_host_is_one_problem(self):
        self.assertEqual(self.problems({'error': 'ssh: connect timed out'}), ['neo: ssh: connect timed out'])

    def test_a_mac_may_be_reached_over_ssh(self):
        mac = dict(HOSTS['neo'], helper=False)
        report = inventory(system='Darwin', tools={'rsync': '/opt/homebrew/bin/rsync', 'ping': '/sbin/ping'})
        self.assertEqual(self.problems(report, mac), [])
        self.assertEqual(self.problems(inventory(system='Windows'), mac), ['neo: a Windows endpoint is not supported'])


class Configuration(unittest.TestCase):
    def load(self, text):
        with tempfile.NamedTemporaryFile('w', suffix='.toml') as stream:
            stream.write(text)
            stream.flush()
            return preflight.load(stream.name)

    def test_checked_in_hosts_file_loads(self):
        config = preflight.load(HERE / 'hosts.toml')
        self.assertEqual(config['links']['lan']['hosts'], ['neo', 'freya'])
        link = config['links']['mac-apollo-10g']
        self.assertEqual((link['hosts'], link['initiator'], link['driver']), (['mac', 'apollo'], 'mac', 'mac'))
        self.assertTrue(config['links']['mac-mars-10g']['retired'])

    def test_bad_entries_are_rejected(self):
        host = '[hosts.a]\nssh="u@a"\nname="a.local"\nhostname="a"\n'
        peer = '[hosts.b]\nssh="u@b"\nname="b.local"\nhostname="b"\n'
        for text in ('[hosts.a]\nssh="-oProxyCommand=x"\nname="a"\nhostname="a"\n',
                     host + 'root="relative"\n',
                     host + '[links.l]\nhosts=["a","missing"]\nmedium="wired"\n',
                     host + peer + '[links.l]\nhosts=["a","b"]\nmedium="fibre"\n',
                     host + peer + '[links.l]\nhosts=["a","b"]\nmedium="wired"\ninterface={c="eth0"}\n',
                     host + peer + '[links.l]\nhosts=["a","b"]\nmedium="wired"\nmin_speed_mbps_by_host={c=4000}\n',
                     host + peer + '[links.l]\nhosts=["a","b"]\nmedium="wired"\nmin_speed_mbps_by_host={a=-1}\n'):
            with self.assertRaises(preflight.ConfigError, msg=text):
                self.load(text)


class Parsers(unittest.TestCase):
    def test_meminfo_is_in_bytes(self):
        text = 'MemTotal:        4142208 kB\nDirty:               12 kB\nHugePages_Total:       0\n'
        self.assertEqual(probe.parse_meminfo(text), {'MemTotal': 4142208 * 1024, 'Dirty': 12 * 1024})

    def test_tcp_counters(self):
        text = ('Ip: Forwarding DefaultTTL\nIp: 1 64\n'
                'Tcp: RtoAlgorithm InSegs OutSegs RetransSegs InErrs OutRsts\nTcp: 1 10 20 3 0 4\n')
        self.assertEqual(probe.parse_snmp_tcp(text),
                         {'InSegs': 10, 'OutSegs': 20, 'RetransSegs': 3, 'InErrs': 0, 'OutRsts': 4})

    def test_ping_summaries(self):
        linux = '5 packets transmitted, 5 received, 0% packet loss, time 804ms\nrtt min/avg/max/mdev = 0.323/0.362/0.410/0.029 ms\n'
        self.assertEqual(probe.parse_ping(linux), {'loss_pct': 0.0, 'rtt_min_ms': 0.323, 'rtt_avg_ms': 0.362,
                                                   'rtt_max_ms': 0.41, 'rtt_mdev_ms': 0.029})
        self.assertEqual(probe.parse_ping('5 packets transmitted, 0 received, 100% packet loss, time 4s\n'),
                         {'loss_pct': 100.0})

    def test_ssh_connection(self):
        self.assertEqual(probe.parse_ssh_connection('192.168.1.219 49296 192.168.1.156 22\n'),
                         {'client_ip': '192.168.1.219', 'client_port': 49296,
                          'server_ip': '192.168.1.156', 'server_port': 22})
        self.assertIsNone(probe.parse_ssh_connection(''))

    def test_wireless_link(self):
        text = ('Connected to aa:bb:cc:dd:ee:ff (on wlan0)\n\tfreq: 5180.0\n\tsignal: -52 dBm\n'
                '\trx bitrate: 866.7 MBit/s VHT-MCS 9\n\ttx bitrate: 650.0 MBit/s VHT-MCS 7\n')
        self.assertEqual(probe.parse_iw_link(text), {'connected': True, 'signal_dbm': -52.0, 'freq_mhz': 5180.0,
                                                     'rx_bitrate_mbps': 866.7, 'tx_bitrate_mbps': 650.0})
        self.assertEqual(probe.parse_iw_link('Not connected.\n'), {'connected': False})

    def test_storage_test_writes_syncs_and_cleans_up(self):
        with tempfile.TemporaryDirectory() as directory:
            report = probe.storage(directory, rounds=3, megabytes=8, pause=0.0)
            self.assertEqual(len(report['seconds']), 3)
            self.assertGreaterEqual(report['slowest_over_fastest'], 1.0)
            self.assertGreater(report['mb_per_s_median'], 0)
            self.assertEqual(os.listdir(directory), [])

    def test_snapshot_and_inventory_run_here(self):
        self.assertIn('loadavg', probe.snapshot())
        self.assertIn('tools', probe.inventory([str(HERE)]))


class Corpora(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = pathlib.Path(self.tmp.name) / 'corpora'

    def generate(self, name, workers=1, replace=False):
        return corpus.generate(name, 'test', self.root, workers, replace)

    def test_draws_are_pinned(self):
        stream = corpus.Stream('golden')
        self.assertEqual((stream.bits(16), stream.below(1000), stream.bits(64)), GOLDEN_DRAWS)
        self.assertEqual((corpus.exp2(10 << 16), corpus.exp2((10 << 16) + 32768), corpus.exp2(-1)), (1024, 1536, 0))

    def test_every_named_corpus_matches_its_pinned_digest(self):
        pinned = json.loads((HERE / 'corpora.json').read_text())
        for name in corpus.SPECS:
            header = self.generate(name)
            self.assertEqual(header['digest'], pinned[f'{name}:test']['digest'], name)
            self.assertEqual(header['bytes'], pinned[f'{name}:test']['bytes'], name)
        for name in corpus.UNIONS:  # from the parts just made, by hard links
            header = corpus.generate_union(name, 'test', self.root, 1, False)
            self.assertEqual(header['digest'], pinned[f'{name}:test']['digest'], name)

    def test_a_union_is_its_parts_and_two_copies_into_one_folder_make_it(self):
        unions = {'u': {'small': 'small-deep', 'large': 'tiny-one'}, 'twice': {'small': 'small-deep', 'large': 'small-deep'}}
        with unittest.mock.patch.dict(corpus.UNIONS, unions):
            header = corpus.generate_union('u', 'test', self.root, 1, False)
            parts = [json.loads((self.root / f'{part}-test.manifest.json').read_text()) for part in ('small-deep', 'tiny-one')]
            self.assertEqual(header['files'], sum(part['files'] for part in parts))
            self.assertEqual(header['bytes'], sum(part['bytes'] for part in parts))
            self.assertEqual((self.root / 'u-test/f0000000.txt').stat().st_ino,
                             (self.root / 'tiny-one-test/f0000000.txt').stat().st_ino)
            # What a two-part arm does: each part into the same destination, in either order.
            for order in (('small-deep', 'tiny-one'), ('tiny-one', 'small-deep')):
                destination = pathlib.Path(self.tmp.name) / ('copy-' + order[0])
                for part in order:
                    shutil.copytree(self.root / f'{part}-test', destination, dirs_exist_ok=True)
                ok, _, different = corpus.verify(destination, self.root / 'u-test.manifest.json', False, 1)
                self.assertTrue(ok, different)
            with self.assertRaisesRegex(SystemExit, 'exists'):
                corpus.generate_union('u', 'test', self.root, 1, False)
            with self.assertRaisesRegex(SystemExit, 'is in both'):
                corpus.generate_union('twice', 'test', self.root, 1, False)

    def test_split_parts_never_share_a_folder(self):
        small = {pathlib.PurePosixPath(path).parts[0] for _, path, _, _ in corpus.plan('small-deep')[1]}
        for name, roles in corpus.UNIONS.items():
            large = {pathlib.PurePosixPath(path).parts[0] for _, path, _, _ in corpus.plan(roles['large'])[1]}
            self.assertFalse(small & large, name)
        self.assertEqual({pathlib.PurePosixPath(path).parent.name for _, path, _, _ in corpus.plan('split-large-late')[1]},
                         {'zz-late'})
        self.assertGreater('zz-late', max(small))  # walked last in name order

    def test_worker_count_does_not_change_the_corpus(self):
        first = self.generate('small-flat')['digest']
        self.assertEqual(self.generate('small-flat', workers=4, replace=True)['digest'], first)

    def test_deep_and_flat_hold_the_same_files(self):
        self.generate('small-flat')
        self.generate('small-deep')

        def files(label):
            lines = (self.root / f'{label}.files.jsonl').read_text().splitlines()
            return sorted((entry['size'], entry['data']) for entry in map(json.loads, lines) if entry['type'] == 'f')
        self.assertEqual(files('small-flat-test'), files('small-deep-test'))

    def test_verify_detects_content_time_and_extra_files(self):
        self.generate('small-flat')
        tree, manifest = self.root / 'small-flat-test', self.root / 'small-flat-test.manifest.json'
        self.assertTrue(corpus.verify(tree, manifest, False, 1)[0])
        victim = tree / 'd0000' / 'f0000000.txt'
        times, data = victim.stat(), bytearray(victim.read_bytes())
        data[0] ^= 1
        victim.write_bytes(data)
        os.utime(victim, ns=(times.st_atime_ns, times.st_mtime_ns))
        os.utime(victim.parent, (corpus.MTIME, corpus.MTIME))
        ok, _, different = corpus.verify(tree, manifest, False, 1)
        self.assertEqual((ok, different), (False, ['d0000/f0000000.txt']))
        self.assertTrue(corpus.verify(tree, manifest, True, 1)[0], 'a quick check does not read content')
        os.utime(victim, (corpus.MTIME + 99, corpus.MTIME + 99))
        self.assertFalse(corpus.verify(tree, manifest, True, 1)[0])
        (tree / 'd0000' / 'extra').write_text('x')
        self.assertIn('d0000/extra', corpus.verify(tree, manifest, True, 1)[2])

    def test_content_verify_ignores_metadata_but_not_contents(self):
        # cp -r keeps names and bytes, not modes or times: a content check passes where the full one fails.
        self.generate('small-flat')
        tree, manifest = self.root / 'small-flat-test', self.root / 'small-flat-test.manifest.json'
        copy = pathlib.Path(self.tmp.name) / 'copy'
        shutil.copytree(tree, copy, copy_function=shutil.copyfile)
        for path in copy.rglob('*'):
            os.chmod(path, 0o700 if path.is_dir() else 0o600)
        self.assertFalse(corpus.verify(copy, manifest, True, 1)[0])
        self.assertEqual(corpus.verify(copy, manifest, False, 1, content=True)[:3:2], (True, []))
        self.assertTrue(corpus.verify(copy, manifest, True, 1, content=True)[0])
        victim = copy / 'd0000' / 'f0000000.txt'
        data = bytearray(victim.read_bytes())
        data[0] ^= 1
        victim.write_bytes(data)
        self.assertEqual(corpus.verify(copy, manifest, False, 1, content=True)[2], ['d0000/f0000000.txt'])
        victim.unlink()
        self.assertIn('d0000/f0000000.txt', corpus.verify(copy, manifest, True, 1, content=True)[2])

    def test_refuses_unowned_and_existing_destinations(self):
        self.root.mkdir(parents=True)
        (self.root / 'valuable').write_text('keep')
        with self.assertRaises(SystemExit):
            self.generate('tiny-one')
        self.assertEqual((self.root / 'valuable').read_text(), 'keep')
        (self.root / 'valuable').unlink()
        self.generate('tiny-one')
        with self.assertRaises(SystemExit):
            self.generate('tiny-one')
        with self.assertRaises(ValueError):
            self.generate('no-such-corpus')

    def test_real_tree_manifest_records_links(self):
        tree = pathlib.Path(self.tmp.name) / 'real'
        (tree / 'sub').mkdir(parents=True)
        (tree / 'sub' / 'a').write_bytes(b'payload')
        os.link(tree / 'sub' / 'a', tree / 'b')
        os.symlink('sub/a', tree / 'link')
        entries = {entry['path']: entry for entry in corpus.scan(tree, True, 1)}
        self.assertEqual(entries['link']['data'], 'sub/a')
        self.assertEqual(entries['sub/a']['link'], 'b')  # the later name points at the first
        self.assertIsNone(entries['b']['link'])
        self.assertEqual(entries['b']['data'], entries['sub/a']['data'])
        header = corpus.describe('real', 'real', tree, list(entries.values()))
        self.assertEqual((header['files'], header['directories'], header['symlinks'], header['hardlinks']),
                         (2, 1, 1, 1))
        self.assertEqual(corpus.digest_of(corpus.scan(tree, True, 1)), corpus.digest_of(corpus.scan(tree, True, 2)))
        inside = subprocess.run([sys.executable, str(HERE / 'corpus.py'), 'manifest', str(tree), '--name', 'real',
                                 '--output', str(tree / 'pin')], capture_output=True, text=True)
        self.assertIn('outside the tree', inside.stderr)


class StagedBuilds(unittest.TestCase):
    RECORD = {'rev12': 'abcdef012345', 'artifacts': {'xs-linux-arm64': {'sha256': 'arm'},
                                                    'xs-linux-amd64': {'sha256': 'amd'}}}
    SCRIPTS = {'probe.py': 'p', 'measure.py': 'm'}
    VERSION = 'xs  version 0.1.0  protocol version 4  git abcdef012345'

    def report(self, **changes):
        report = {'machine': 'aarch64', 'files': {'xs-abcdef012345': 'arm', 'probe.py': 'p', 'measure.py': 'm'},
                  'versions': {'xs-abcdef012345': self.VERSION},
                  'rsync': {'path': '/usr/bin/rsync', 'sha256': 'r', 'version': 'rsync  version 3.4.1'}}
        for key, value in changes.items():
            if isinstance(value, dict):
                report[key] = dict(report[key], **value)
            else:
                report[key] = value
        return report

    def problems(self, report):
        return stage.check_host('neo', self.RECORD, self.SCRIPTS, report)

    def test_recorded_build_passes(self):
        self.assertEqual(self.problems(self.report()), [])
        self.assertEqual(self.problems(self.report(machine='x86_64', files={'xs-abcdef012345': 'amd'})), [])

    def test_tunables_build_is_a_separate_build_of_the_same_commit(self):
        record = {'rev12': 'abcdef012345-tune', 'git': 'abcdef012345', 'tunables': True, 'artifacts': self.RECORD['artifacts']}
        report = self.report(files={'xs-abcdef012345-tune': 'arm'}, versions={'xs-abcdef012345-tune': self.VERSION + '  tunables'})
        self.assertEqual(stage.check_host('neo', record, self.SCRIPTS, report), [])
        # The release binary under the tunables name, or the reverse, is refused.
        report = self.report(files={'xs-abcdef012345-tune': 'arm'}, versions={'xs-abcdef012345-tune': self.VERSION})
        self.assertTrue(any('is not a tunables build' in p for p in stage.check_host('neo', record, self.SCRIPTS, report)))
        report = self.report(versions={'xs-abcdef012345': self.VERSION + '  tunables'})
        self.assertTrue(any('is a tunables build' in p for p in self.problems(report)))
        self.assertIsNone(stage.version_problem(self.VERSION + '  tunables', 'abcdef012345', True))

    def test_stale_binary_is_refused(self):
        problems = self.problems(self.report(files={'xs-abcdef012345': 'older build'}))
        self.assertEqual(problems, ['neo: xs-abcdef012345 is not the recorded build of abcdef012345 '
                                    '(stale or replaced)'])

    def test_binary_for_the_other_architecture_is_refused(self):
        self.assertTrue(any('stale or replaced' in p for p in self.problems(self.report(machine='x86_64'))))

    def test_missing_binary_is_refused(self):
        self.assertIn('neo: xs-abcdef012345 is not staged', self.problems(self.report(files={'xs-abcdef012345': None})))

    def test_dirty_or_other_revision_is_refused(self):
        dirty = self.report(versions={'xs-abcdef012345': self.VERSION + '-dirty'})
        self.assertTrue(any('built from a dirty tree' in p for p in self.problems(dirty)))
        other = self.report(versions={'xs-abcdef012345': self.VERSION.replace('abcdef012345', '111111111111')})
        self.assertTrue(any('expected git abcdef012345' in p for p in self.problems(other)))
        longer = self.report(versions={'xs-abcdef012345': self.VERSION + '9'})
        self.assertTrue(any('expected git abcdef012345' in p for p in self.problems(longer)))
        silent = self.report(versions={'xs-abcdef012345': None})
        self.assertTrue(any('does not run' in p for p in self.problems(silent)))

    def test_changed_or_missing_script_is_refused(self):
        self.assertIn('neo: probe.py differs from the working copy', self.problems(self.report(files={'probe.py': 'x'})))
        self.assertIn('neo: measure.py is not staged', self.problems(self.report(files={'measure.py': None})))

    def test_unsupported_host_and_probe_failure(self):
        self.assertEqual(self.problems(self.report(machine='riscv64')), ['neo: no build for a Linux riscv64 host'])
        self.assertEqual(self.problems(self.report(system='Darwin', machine='arm64')),
                         ['neo: no build for a Darwin arm64 host'])

    def test_each_kind_of_host_gets_its_own_build(self):
        self.assertEqual(stage.artifact_for('Linux', 'x86_64'), 'xs-linux-amd64')
        self.assertEqual(stage.artifact_for('Linux', 'aarch64'), 'xs-linux-arm64')
        self.assertEqual(stage.artifact_for('Darwin', 'arm64'), 'xs-darwin-arm64')
        self.assertIsNone(stage.artifact_for('Linux', 'riscv64'))
        record = dict(self.RECORD, artifacts=dict(self.RECORD['artifacts'], **{'xs-darwin-arm64': {'sha256': 'mac'}}))
        report = self.report(system='Darwin', machine='arm64', files={'xs-abcdef012345': 'mac'})
        self.assertEqual(stage.check_host('mac', record, self.SCRIPTS, report), [])
        self.assertTrue(any('stale or replaced' in p for p in
                            stage.check_host('mac', record, self.SCRIPTS, self.report(system='Darwin', machine='arm64'))))
        self.assertEqual(self.problems({'error': 'ssh timed out'}), ['neo: ssh timed out'])

    XS_RS = {'engine': 'xs-rs', 'rev12': 'abcdef012345', 'git': '0123456789ab', 'tunables': False,
             'artifacts': {'xs-rs-linux-amd64': {'sha256': 'amd'}, 'xs-rs-darwin-arm64': {'sha256': 'mac'}}}
    XS_RS_VERSION = 'xs-rs 0.1.0 (protocol 4, git 0123456789ab)'

    def test_xs_rs_is_staged_under_its_own_name_and_checked_by_its_stamp(self):
        self.assertEqual(stage.artifact_for('Darwin', 'arm64', 'xs-rs'), 'xs-rs-darwin-arm64')
        self.assertEqual(stage.binary_name(self.XS_RS), 'xs-rs-abcdef012345')
        self.assertEqual(stage.binary_name(self.RECORD), 'xs-abcdef012345')
        report = lambda version, digest='amd', machine='x86_64', system='Linux': self.report(
            system=system, machine=machine, files={'xs-rs-abcdef012345': digest}, versions={'xs-rs-abcdef012345': version})
        check = lambda report: stage.check_host('apollo', self.XS_RS, self.SCRIPTS, report)
        self.assertEqual(check(report(self.XS_RS_VERSION)), [])
        self.assertEqual(check(report(self.XS_RS_VERSION, 'mac', 'arm64', 'Darwin')), [])
        self.assertTrue(any('stale or replaced' in p for p in check(report(self.XS_RS_VERSION, 'mac'))))
        self.assertTrue(any('dirty tree' in p for p in check(report(self.XS_RS_VERSION.replace(')', '-dirty)')))))
        # The commit built is not the stamp: xs-rs names the newest commit that touched xs/rs/.
        self.assertTrue(any('expected git 0123456789ab' in p
                            for p in check(report(self.XS_RS_VERSION.replace('0123456789ab', 'abcdef012345')))))
        self.assertTrue(any('does not run' in p for p in check(report(None))))
        self.assertTrue(any('no build for a Linux aarch64' in p for p in check(report(self.XS_RS_VERSION, machine='aarch64'))))

    def test_xs_rs_stamp_is_the_newest_commit_under_xs_rs(self):
        stamp = stage.xs_rs_stamp(stage.resolve('HEAD'))
        newest = subprocess.run(['git', '-C', str(stage.REPO.parent), 'log', '-1', '--format=%h', '--abbrev=12',
                                 'HEAD', '--', 'xs/rs'], capture_output=True, text=True).stdout.strip()
        self.assertEqual(stamp, newest)

    def test_only_commits_can_be_built(self):
        with self.assertRaises(SystemExit):
            stage.resolve('no-such-revision')
        self.assertEqual(len(stage.resolve('HEAD')), 40)

    def test_staged_probe_reports_hashes_and_refuses_paths(self):
        with tempfile.TemporaryDirectory() as root:
            (pathlib.Path(root) / 'bin').mkdir()
            (pathlib.Path(root) / 'bin' / 'probe.py').write_bytes(b'x')
            report = probe.staged(root, ['probe.py', 'absent'])
            self.assertEqual(report['files'], {
                'probe.py': '2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881', 'absent': None})
        result = subprocess.run([sys.executable, str(HERE / 'probe.py'), 'staged', '--root', '/tmp', '../etc/passwd'],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)

    def test_staged_probe_fingerprints_the_selected_rsync(self):
        with tempfile.TemporaryDirectory() as root:
            program = pathlib.Path(root) / 'selected-rsync'
            program.write_text('#!/bin/sh\nprintf "GNU rsync test version\\n"\n')
            program.chmod(0o755)
            report = probe.staged(root, [], rsync_program=str(program))
            self.assertEqual(report['rsync']['path'], str(program))
            self.assertEqual(report['rsync']['version'], 'GNU rsync test version')
            self.assertEqual(report['rsync']['sha256'], probe.file_sha256(program))

    def test_scripts_are_looked_for_in_the_named_bundle_and_binaries_beside_it(self):
        with tempfile.TemporaryDirectory() as root:
            for place, name, data in (('bin', 'probe.py', b'old'), ('lib/abc', 'probe.py', b'new'), ('bin', 'xs-r', b'binary')):
                (pathlib.Path(root) / place).mkdir(parents=True, exist_ok=True)
                (pathlib.Path(root) / place / name).write_bytes(data)
            digest = lambda data: __import__('hashlib').sha256(data).hexdigest()
            self.assertEqual(probe.staged(root, ['probe.py', 'xs-r'])['files'],
                             {'probe.py': digest(b'old'), 'xs-r': digest(b'binary')})
            self.assertEqual(probe.staged(root, ['probe.py', 'xs-r', 'agent.py'], 'abc')['files'],
                             {'probe.py': digest(b'new'), 'xs-r': digest(b'binary'), 'agent.py': None})
        result = subprocess.run([sys.executable, str(HERE / 'probe.py'), 'staged', '--root', '/tmp', '--bundle', '../x', 'a'],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)


class Plans(unittest.TestCase):
    SPEC = {'id': 'E99', 'sha256': 'spec', 'kind': 'screening', 'hypothesis': 'h', 'primary': 'wall_s',
            'control': 'rsync', 'blocks': 4, 'verify': 'first-last',
            'arms': {'rsync': {'tool': 'rsync'}, 'fast': {'tool': 'rsync', 'flags': ['-a', '-W']},
                     'other': {'tool': 'rsync', 'flags': ['-rt']}},
            'matrix': {'link': 'lan', 'corpus': ['tiny-one', 'small-flat'], 'scenario': ['fresh', 'noop'],
                       'direction': ['neo>freya', 'freya>neo'], 'client': ['sender', 'receiver']}}

    def setUp(self):
        self.config = preflight.load(HERE / 'hosts.toml')
        self.pins = json.loads((HERE / 'corpora.json').read_text())

    def make(self, seed=1, **changes):
        return plan.make_plan(dict(self.SPEC, **changes), self.config, self.pins, seed, 'run')

    LOCAL = {'link': 'neo-local-ssd', 'corpus': ['tiny-one'], 'scenario': ['fresh'], 'direction': ['neo>neo-ssd'],
             'client': ['receiver'], 'cache': ['cold']}

    def test_crypto_sentinels_plan_setup_and_both_transfer_directions(self):
        experiments = HERE.parent / 'experiments'
        with unittest.mock.patch.object(stage, 'load_build', return_value={'rev12': 'test', 'artifacts': {}}):
            setup = plan.load_spec(experiments / 'S4a-ssh-setup.toml')
            setup = plan.make_plan(setup, self.config, self.pins, 1, 'setup')
            throughput = plan.load_spec(experiments / 'S4b-ssh-throughput.toml')
            throughput = plan.make_plan(throughput, self.config, self.pins, 2, 'throughput')
        self.assertEqual(len(setup['cells']), 12)
        self.assertEqual(setup['writes'], {'freya': 0, 'orion': 4 * 19 * 2 * 3})
        self.assertEqual({(cell['ssh_setup']['reuse'], cell['ssh_setup']['delay_ms']) for cell in setup['cells']},
                         {(False, 0), (False, 50), (True, 0), (True, 50)})
        self.assertIn('delayssh.py', setup['scripts'])
        self.assertEqual({(cell['sender'], cell['client']) for cell in throughput['cells']},
                         {('freya', 'sender'), ('orion', 'receiver')})
        self.assertEqual(throughput['corpora']['large-text-test']['bytes'], 1 << 30)

    def test_local_link_plans_cp_beside_rsync_without_interfaces(self):
        arms = {'rsync': {'tool': 'rsync', 'flags': ['-aH']}, 'cp-r': {'tool': 'cp', 'flags': ['-r'], 'verify': 'content'},
                'cp-a': {'tool': 'cp', 'flags': ['-a']}}
        made = self.make(arms=arms, matrix=self.LOCAL)
        self.assertTrue(made['local_link'])
        self.assertEqual(made['driver'], 'neo-ssd')
        self.assertEqual([cell['receiver'] for cell in made['cells']], ['neo-ssd'])
        by_name = {arm['name']: arm for arm in made['arms']}
        self.assertEqual((by_name['cp-r']['binary']['neo-ssd'], by_name['cp-r']['verify']), ('cp', 'content'))
        self.assertNotIn('verify', by_name['cp-a'])
        self.assertIsNone(made['hosts']['neo-ssd']['interface'])

    def test_cp_and_content_verify_only_on_a_local_link_and_fresh(self):
        with self.assertRaisesRegex(plan.SpecError, 'local link'):
            self.make(arms={'rsync': {'tool': 'rsync'}, 'cp': {'tool': 'cp'}})
        with self.assertRaisesRegex(plan.SpecError, 'fresh'):
            self.make(arms={'rsync': {'tool': 'rsync'}, 'cp': {'tool': 'cp'}}, matrix=dict(self.LOCAL, scenario=['noop']))
        with self.assertRaisesRegex(plan.SpecError, 'local links only'):
            self.make(arms={'rsync': {'tool': 'rsync', 'verify': 'content'}})
        with self.assertRaisesRegex(plan.SpecError, 'cp arm takes'):
            self.make(arms={'rsync': {'tool': 'rsync'}, 'cp': {'tool': 'cp', 'flags': ['-r', '--remove-destination']}},
                      matrix=self.LOCAL)
        with self.assertRaisesRegex(plan.SpecError, 'receiver drives'):
            self.make(arms={'rsync': {'tool': 'rsync'}}, matrix=dict(self.LOCAL, direction=['neo-ssd>neo']))

    def test_rsync_executable_is_explicit_per_host(self):
        self.config['hosts']['neo']['rsync'] = '/opt/gnu/bin/rsync'
        made = self.make()
        for arm in made['arms']:
            self.assertEqual(arm['binary']['neo'], '/opt/gnu/bin/rsync')
            self.assertEqual(arm['binary']['freya'], 'rsync')

    def xs_plan(self, build, **arm):
        arms = {'rsync': {'tool': 'rsync'}, 'xs': dict({'tool': 'xs', 'rev': 'abcdef012345'}, **arm)}
        record = dict({'rev12': 'abcdef012345', 'artifacts': {}}, **build)
        with unittest.mock.patch.object(plan.stage, 'load_build', return_value=record):
            return self.make(arms=arms)

    def test_tune_and_metrics_need_a_tunables_build(self):
        tunables = {'rev12': 'abcdef012345-tune', 'tunables': True}
        made = self.xs_plan(tunables, tune='jobs=1,write_chunk=262144', metrics=True)
        arm = made['arms'][1]
        self.assertEqual(arm['tune'], {'sender': 'jobs=1,write_chunk=262144', 'receiver': 'jobs=1,write_chunk=262144'})
        self.assertTrue(arm['metrics'])
        self.assertEqual(arm['binary']['neo'], self.config['hosts']['neo']['root'] + '/bin/xs-abcdef012345-tune')
        self.assertEqual(self.xs_plan(tunables, tune={'sender': 'jobs=1'})['arms'][1]['tune'], {'sender': 'jobs=1'})
        self.assertNotIn('tune', self.xs_plan(tunables)['arms'][1])
        for arm in ({'tune': 'jobs=1'}, {'metrics': True}):
            with self.assertRaises(plan.SpecError):
                self.xs_plan({}, **arm)
        for bad in ('jobs=1; reboot', 'jobs', 'jobs=one', {'client': 'jobs=1'}, 'jobs=1,', 7):
            with self.assertRaises(plan.SpecError, msg=bad):
                self.xs_plan(tunables, tune=bad)

    MIXED = {'link': 'mac-apollo-10g', 'corpus': ['split-mixed', 'split-mixed-late'], 'scenario': ['fresh'],
             'direction': ['mac>apollo', 'apollo>mac'], 'client': ['initiator'], 'cache': ['warm']}

    def mixed_plan(self, **arms):
        arms = arms or {'mix': {'tool': 'xs-rs', 'rev': 'abcdef012345'},
                        'large-first': {'tool': 'xs-rs', 'rev': 'abcdef012345', 'parts': ['large', 'small'], 'mode': 'serial'},
                        'concurrent': {'tool': 'xs-rs', 'rev': 'abcdef012345', 'parts': ['small', 'large'], 'mode': 'concurrent'},
                        'rsync': {'tool': 'rsync', 'flags': ['-a']}}
        record = {'engine': 'xs-rs', 'rev12': 'abcdef012345', 'git': '0123456789ab',
                  'artifacts': {'xs-rs-linux-amd64': {'sha256': 'amd'}, 'xs-rs-darwin-arm64': {'sha256': 'mac'}}}
        with unittest.mock.patch.object(plan.stage, 'load_build', return_value=record) as load:
            made = self.make(arms=arms, matrix=self.MIXED, control='mix' if 'mix' in arms else next(iter(arms)))
        return made, load

    def test_xs_rs_arms_run_their_own_build(self):
        made, load = self.mixed_plan()
        load.assert_any_call('abcdef012345', 'xs-rs')
        arm = {arm['name']: arm for arm in made['arms']}['mix']
        self.assertEqual(arm['binary'], {'mac': '/Users/sanjee/benchmarks/xsbench.noindex/bin/xs-rs-abcdef012345',
                                         'apollo': '/home/sanjee/benchmarks/xs/lab/bin/xs-rs-abcdef012345'})
        self.assertEqual(arm['artifacts'], {'xs-rs-linux-amd64': 'amd', 'xs-rs-darwin-arm64': 'mac'})
        self.assertEqual({cell['client'] for cell in made['cells']}, {'sender', 'receiver'})  # the Mac starts both ways
        self.assertEqual(made['driver'], 'mac')
        with self.assertRaisesRegex(plan.SpecError, 'for the C\+\+ xs'):
            self.mixed_plan(mix={'tool': 'xs-rs', 'rev': 'r', 'metrics': True}, rsync={'tool': 'rsync'})

    def test_two_part_arms_copy_a_union_corpus_part_by_part(self):
        made, _ = self.mixed_plan()
        arms = {arm['name']: arm for arm in made['arms']}
        self.assertEqual((arms['large-first']['parts'], arms['large-first']['mode']), (['large', 'small'], 'serial'))
        self.assertEqual(arms['concurrent']['mode'], 'concurrent')
        self.assertNotIn('parts', arms['mix'])
        self.assertEqual(made['parts'], {'split-mixed': {'small': 'small-deep', 'large': 'split-large'},
                                         'split-mixed-late': {'small': 'small-deep', 'large': 'split-large-late'}})
        for name in ('small-deep', 'split-large', 'split-large-late'):
            self.assertEqual(made['corpora'][name]['digest'], self.pins[f'{name}:full']['digest'])
        # A part is written once per sample, like the union it makes: the budget counts the union.
        union = sum(self.pins[f'{name}:full']['bytes'] for name in self.MIXED['corpus'])
        self.assertEqual(made['writes']['apollo'], union * 4 * 4)
        self.assertEqual(self.make()['parts'], {})
        with self.assertRaisesRegex(plan.SpecError, 'union corpora only'):
            with unittest.mock.patch.object(plan.stage, 'load_build', return_value={'rev12': 'r', 'artifacts': {}}):
                self.make(arms={'rsync': {'tool': 'rsync'}, 'two': {'tool': 'rsync', 'parts': ['large', 'small'],
                                                                     'mode': 'serial'}},
                          matrix=dict(self.MIXED, corpus=['split-mixed', 'small-deep']))

    def test_a_plan_names_its_script_bundle_and_what_it_will_write(self):
        made = self.make()
        self.assertEqual(made['bundle'], stage.bundle_id())
        each = sum(self.pins[name + ':full']['bytes'] for name in ('tiny-one', 'small-flat'))
        # Per receiver: two client roles; four blocks of three arms fresh, and one seeded copy per arm for the no-op cells.
        self.assertEqual(made['writes'], {'neo': each * 2 * (4 * 3 + 3), 'freya': each * 2 * (4 * 3 + 3)})
        one_way = self.make(matrix=dict(self.SPEC['matrix'], direction=['neo>freya'], scenario=['noop']))
        self.assertEqual(one_way['writes'], {'neo': 0, 'freya': each * 2 * 3})

    def test_the_bundle_name_follows_the_scripts(self):
        hashes = stage.script_hashes()
        self.assertEqual(stage.bundle_id(), stage.bundle_id(dict(reversed(list(hashes.items())))), 'order must not matter')
        self.assertNotEqual(stage.bundle_id(), stage.bundle_id(dict(hashes, **{'agent.py': 'changed'})))
        self.assertEqual(len(stage.bundle_id()), 12)
        self.assertIn('runner.py', hashes)

    def test_every_block_holds_every_arm_once(self):
        made = self.make()
        self.assertEqual(len(made['cells']), 16)
        self.assertEqual(len(made['blocks']), 16 * 4)
        for block in made['blocks']:
            for order in block['orders']:
                self.assertEqual(sorted(order), ['fast', 'other', 'rsync'])

    def test_cells_are_interleaved_round_by_round(self):
        blocks = self.make()['blocks']
        for start in range(0, len(blocks), 16):
            round_ = blocks[start:start + 16]
            self.assertEqual(len({block['cell'] for block in round_}), 16)
            self.assertEqual({block['block'] for block in round_}, {start // 16})

    def test_order_depends_only_on_the_seed(self):
        self.assertEqual(self.make(seed=7)['blocks'], self.make(seed=7)['blocks'])
        self.assertNotEqual(self.make(seed=7)['blocks'], self.make(seed=8)['blocks'])
        orders = {tuple(block['orders'][0]) for block in self.make()['blocks']}
        self.assertGreater(len(orders), 3, 'arm order is not randomized')

    def test_first_and_last_blocks_are_verified_in_full(self):
        made = self.make()
        self.assertEqual({block['block'] for block in made['blocks'] if block['verify_full']}, {0, 3})
        self.assertTrue(all(block['verify_full'] for block in self.make(verify='full')['blocks']))

    def test_plan_names_pinned_corpora_and_declared_interfaces(self):
        made = self.make()
        self.assertEqual(made['corpora']['small-flat']['digest'], self.pins['small-flat:full']['digest'])
        self.assertEqual(made['hosts']['neo']['interface'], 'eth0')
        self.assertEqual(made['driver'], 'neo')
        self.assertIn('agent.py', made['scripts'])

    def test_injected_slowdown_is_a_share_of_the_baseline(self):
        arms = dict(self.SPEC['arms'], slow={'tool': 'rsync', 'inject_fraction': 0.06})
        with self.assertRaises(plan.SpecError):
            self.make(arms=arms)
        baseline = {cell['id']: 10.0 for cell in self.make()['cells']}
        made = plan.make_plan(dict(self.SPEC, arms=arms), self.config, self.pins, 1, 'run', baseline)
        slow = next(arm for arm in made['arms'] if arm['name'] == 'slow')
        self.assertEqual(set(slow['delay_s'].values()), {0.6})
        self.assertNotIn('delay_s', made['arms'][0])

    def test_client_role_can_be_left_to_the_arms(self):
        matrix = dict(self.SPEC['matrix'], client=['arm'])
        with self.assertRaises(plan.SpecError):
            self.make(matrix=matrix)
        arms = {'rsync': {'tool': 'rsync', 'client': 'sender'}, 'pull': {'tool': 'rsync', 'client': 'receiver'}}
        made = self.make(matrix=matrix, arms=arms)
        self.assertEqual([arm['client'] for arm in made['arms']], ['sender', 'receiver'])
        self.assertTrue(all(cell['client'] == 'arm' for cell in made['cells']))
        with self.assertRaises(plan.SpecError):
            self.make(arms=dict(arms, odd={'tool': 'rsync', 'client': 'both'}))

    def test_one_way_link_makes_its_initiator_the_client(self):
        spec = dict(self.SPEC, matrix={'link': 'mac-mars', 'corpus': ['tiny-one'], 'scenario': ['fresh'],
                                       'direction': ['mac>mars', 'mars>mac'], 'client': ['initiator']})
        self.config['hosts']['mac']['local'] = True  # as when the Mac was the controller
        made = self.make(matrix=spec['matrix'])
        self.assertEqual({cell['sender']: cell['client'] for cell in made['cells']}, {'mac': 'sender', 'mars': 'receiver'})
        self.assertEqual((made['driver'], made['results'], made['background']), ('mac', 'supplementary', True))
        self.assertTrue(made['hosts']['mac']['local'] and not made['hosts']['mars']['local'])
        for client in (['sender'], ['receiver'], ['arm']):
            with self.assertRaises(plan.SpecError, msg=client):
                self.make(matrix=dict(spec['matrix'], client=client))
        with self.assertRaises(plan.SpecError):
            self.make(matrix=dict(self.SPEC['matrix'], client=['initiator']))

    def test_bad_specs_are_rejected(self):
        for changes in ({'matrix': dict(self.SPEC['matrix'], corpus=['unpinned'])},
                        {'matrix': dict(self.SPEC['matrix'], direction=['neo>mars'])},
                        {'matrix': dict(self.SPEC['matrix'], scenario=['update-101pct'])},
                        {'matrix': dict(self.SPEC['matrix'], link='nowhere')}):
            with self.assertRaises(plan.SpecError, msg=changes):
                self.make(**changes)
        for text in ('id="x"\n', 'id="E1"\nhypothesis="h"\nkind="guess"\nprimary="wall_s"\ncontrol="a"\nblocks=1\n'
                     '[arms.a]\ntool="rsync"\n[arms.b]\ntool="rsync"\n[matrix]\n',
                     'id="E1"\nhypothesis="h"\nkind="screening"\nprimary="wall_s"\ncontrol="a"\nblocks=1\n'
                     '[arms.a]\ntool="rsync"\n[arms.b]\ntool="xs"\n[matrix]\n',
                     *('id="E1"\nhypothesis="h"\nkind="screening"\nprimary="wall_s"\ncontrol="a"\nblocks=1\n'
                       '[arms.a]\ntool="rsync"\n[arms.b]\n' + arm + '\n[matrix]\n'
                       for arm in ('tool="xs-rs"', 'tool="rsync"\nparts=["large","large"]\nmode="serial"',
                                   'tool="rsync"\nparts=["large","small"]', 'tool="rsync"\nparts=["large","small"]\nmode="later"',
                                   'tool="pipe"\nparts=["large","small"]\nmode="serial"'))):
            with tempfile.NamedTemporaryFile('w', suffix='.toml') as stream:
                stream.write(text)
                stream.flush()
                with self.assertRaises(plan.SpecError, msg=text):
                    plan.load_spec(stream.name)

    def test_checked_in_smoke_spec_loads(self):
        spec = plan.load_spec(HERE.parent / 'experiments' / 'E00-smoke.toml')
        self.assertEqual(spec['control'], 'rsync')


class AgentPieces(unittest.TestCase):
    def hosts(self):
        spec = lambda root, ssh: {'ssh': ssh, 'root': root, 'interface': 'eth0', 'helper': True}
        return {'neo': agent.Host('neo', spec('/n', 'u@neo.local'), True),
                'freya': agent.Host('freya', spec('/f', 'u@freya.local'), False)}

    CELL = {'id': 'tiny-one.fresh.neo-freya.sender.warm', 'corpus': 'tiny-one', 'scenario': 'fresh',
            'sender': 'neo', 'receiver': 'freya', 'client': 'sender', 'link': 'lan', 'cache': 'warm'}
    XS = {'name': 'xs', 'tool': 'xs', 'flags': ['-a'], 'binary': {'neo': '/n/bin/xs-r', 'freya': '/f/bin/xs-r'}}
    RSYNC = {'name': 'rsync', 'tool': 'rsync', 'flags': ['-a'], 'binary': {'neo': 'rsync', 'freya': 'rsync'}}

    def test_receiver_manifest_without_source_tree(self):
        with tempfile.TemporaryDirectory() as root:
            host = agent.Host('receiver', {'ssh': '', 'root': root, 'interface': ''}, True)
            run = agent.Run.__new__(agent.Run)
            pinned = {'digest': 'full', 'quick_digest': 'quick'}
            run.ensure_receiver_manifest(host, 'large-four', pinned)
            path = pathlib.Path(root) / 'corpora/large-four.manifest.json'
            self.assertEqual(json.loads(path.read_text()), pinned)
            self.assertFalse((path.parent / 'large-four').exists())
            path.write_text(json.dumps(dict(pinned, extra='preserved')))
            run.ensure_receiver_manifest(host, 'large-four', pinned)
            self.assertEqual(json.loads(path.read_text())['extra'], 'preserved')
            with self.assertRaisesRegex(RuntimeError, 'differs from the pinned corpus'):
                run.ensure_receiver_manifest(host, 'large-four', dict(pinned, digest='wrong'))
            self.assertEqual(json.loads(path.read_text())['digest'], 'full')

    def test_local_link_copies_in_place_with_no_ssh(self):
        spec = lambda root: {'ssh': 'u@neo.local', 'root': root, 'interface': None, 'helper': True}
        hosts = {'neo': agent.Host('neo', spec('/n'), True), 'neo-ssd': agent.Host('neo-ssd', spec('/s'), True)}
        cell = {'id': 'tiny-one.fresh.neo-neo-ssd.receiver.cold', 'corpus': 'tiny-one', 'scenario': 'fresh',
                'sender': 'neo', 'receiver': 'neo-ssd', 'client': 'receiver', 'link': 'neo-local-ssd', 'cache': 'cold'}
        xs = {'name': 'xs', 'tool': 'xs', 'flags': ['-aH'], 'binary': {'neo': '/n/bin/xs-r', 'neo-ssd': '/s/bin/xs-r'}}
        client, peer, argv, _ = agent.transfer_command(xs, cell, hosts, 'run1', 'tag', local_link=True)
        self.assertEqual((client.name, peer.name), ('neo-ssd', 'neo'))
        self.assertNotIn('-e', argv)
        self.assertEqual(argv[3:8], ['python3', '/s/bin/measure.py', '--metrics', '/s/work/run1/logs/tag.client.json', '--'])
        self.assertEqual(argv[8:], ['/s/bin/xs-r', '-aH', '--stats', '--no-fallback', '--no-progress',
                                    '/n/corpora/tiny-one/', f'/s/work/run1/{cell["id"]}/xs/'])
        cp = {'name': 'cp-r', 'tool': 'cp', 'flags': ['-r'], 'binary': {'neo': 'cp', 'neo-ssd': 'cp'}}
        _, _, argv, _ = agent.transfer_command(cp, cell, hosts, 'run1', 'tag', local_link=True)
        self.assertEqual(argv[8:], ['cp', '-r', '/n/corpora/tiny-one/.', f'/s/work/run1/{cell["id"]}/cp-r'])
        pipe = {'name': 'tar', 'tool': 'pipe', 'flags': [], 'streams': 1, 'codec': 'none', 'local': False,
                'binary': {'neo': 'xspipe.py', 'neo-ssd': 'xspipe.py'}}
        client, _, argv, _ = agent.transfer_command(pipe, cell, hosts, 'run1', 'tag', local_link=True)
        self.assertEqual(client.name, 'neo-ssd')
        self.assertNotIn('--rsh', argv)
        self.assertEqual(argv[argv.index('--src') + 1], '/n/corpora/tiny-one')

    def test_push_runs_on_the_sender_and_measures_both_ends(self):
        client, peer, argv, script = agent.transfer_command(self.XS, self.CELL, self.hosts(), 'run1', 'tag')
        self.assertEqual((client.name, peer.name), ('neo', 'freya'))
        self.assertEqual(argv[:3], ['env', 'XSYNC_CONFIG=', 'XSYNC_OPTS='])
        self.assertEqual(argv[3:8], ['python3', '/n/bin/measure.py', '--metrics', '/n/work/run1/logs/tag.client.json', '--'])
        self.assertEqual(argv[8:13], ['/n/bin/xs-r', '-a', '--stats', '--no-fallback', '--no-progress'])
        self.assertIn('--rsync-path=python3 /f/bin/measure.py --metrics /f/work/run1/logs/tag.peer.json -- /f/bin/xs-r', argv)
        self.assertEqual(argv[-2:], ['/n/corpora/tiny-one/',
                                     'u@freya.local:/f/work/run1/tiny-one.fresh.neo-freya.sender.warm/xs/'])
        self.assertTrue(script.endswith('> /n/work/run1/logs/tag.out 2> /n/work/run1/logs/tag.err'))

    def test_xs_rs_runs_without_progress_or_fallback(self):
        arm = dict(self.XS, tool='xs-rs', binary={'neo': '/n/bin/xs-rs-r', 'freya': '/f/bin/xs-rs-r'})
        _, _, argv, _ = agent.transfer_command(arm, self.CELL, self.hosts(), 'run1', 'tag')
        self.assertEqual(argv[8:13], ['/n/bin/xs-rs-r', '-a', '--stats', '--no-fallback', '--progress=never'])
        self.assertIn('--rsync-path=python3 /f/bin/measure.py --metrics /f/work/run1/logs/tag.peer.json -- /f/bin/xs-rs-r', argv)

    def test_a_two_part_arm_runs_each_part_into_one_destination_under_one_measure(self):
        cell = dict(self.CELL, id='split-mixed.fresh.neo-freya.sender.warm', corpus='split-mixed')
        parts = {'split-mixed': {'small': 'small-deep', 'large': 'split-large'}}
        for mode in ('serial', 'concurrent'):
            arm = dict(self.XS, name='two', parts=['large', 'small'], mode=mode)
            client, peer, argv, script = agent.transfer_command(arm, cell, self.hosts(), 'run1', 'tag', parts=parts)
            self.assertEqual((client.name, peer.name), ('neo', 'freya'))
            self.assertEqual(argv[3:10], ['python3', '/n/bin/measure.py', '--metrics', '/n/work/run1/logs/tag.client.json',
                                          '--', 'sh', '-c'])
            inner = argv[10]
            self.assertEqual(inner.count('/n/bin/xs-r -a --stats'), 2)
            # The large part first, each with its own measured run, logs and peer metrics, into one destination.
            self.assertLess(inner.index('/n/corpora/split-large/'), inner.index('/n/corpora/small-deep/'))
            for index in (0, 1):
                self.assertIn(f'/n/work/run1/logs/tag.p{index}.client.json', inner)
                self.assertIn(f'/f/work/run1/logs/tag.p{index}.peer.json', inner)
                self.assertIn(f'> /n/work/run1/logs/tag.p{index}.out 2> /n/work/run1/logs/tag.p{index}.err', inner)
            self.assertEqual(inner.count(f'u@freya.local:/f/work/run1/{cell["id"]}/two/'), 2)
            self.assertIn(' && ' if mode == 'serial' else ' & p1=$!', inner)
            self.assertTrue(script.endswith('> /n/work/run1/logs/tag.out 2> /n/work/run1/logs/tag.err'))

    def test_parts_run_in_order_or_together_and_fail_if_either_does(self):
        with tempfile.TemporaryDirectory() as folder:
            for mode, first, status, second_ran in (('serial', 'exit 3', 3, False), ('serial', 'true', 0, True),
                                                    ('concurrent', 'exit 3', 1, True), ('concurrent', 'true', 0, True)):
                mark = pathlib.Path(folder) / f'{mode}-{status}'
                done = subprocess.run(['sh', '-c', agent.combined([f'sleep 0.1; {first}', f'touch {mark}'], mode)])
                self.assertEqual((done.returncode, mark.exists()), (status, second_ran), (mode, first))

    def test_two_runs_stats_add_up(self):
        self.assertEqual(agent.summed_stats([{'number_of_files': 6, 'total_bytes_sent': 10, 'sent_rate': 2.0},
                                             {'number_of_files': 100, 'total_bytes_sent': 5}]),
                         {'number_of_files': 106, 'total_bytes_sent': 15})

    def test_each_end_of_a_tunables_build_gets_its_own_constants_and_metrics_file(self):
        arm = dict(self.XS, tune={'sender': 'jobs=1,write_chunk=262144', 'receiver': 'jobs=4'}, metrics=True)
        _, _, argv, _ = agent.transfer_command(arm, self.CELL, self.hosts(), 'run1', 'tag')
        end = argv.index('--')
        self.assertEqual(argv[7:end], ['--env', 'XSYNC_TUNE=jobs=1,write_chunk=262144',
                                       '--env', 'XSYNC_METRICS=/n/work/run1/logs/tag.client.engine.json'])
        self.assertIn('--rsync-path=python3 /f/bin/measure.py --metrics /f/work/run1/logs/tag.peer.json '
                      '--env XSYNC_TUNE=jobs=4 --env XSYNC_METRICS=/f/work/run1/logs/tag.peer.engine.json '
                      '-- /f/bin/xs-r', argv)
        # A pull swaps the ends: the client is then the receiver.
        pull = dict(self.CELL, client='receiver')
        client, _, argv, _ = agent.transfer_command(arm, pull, self.hosts(), 'run1', 'tag')
        self.assertEqual(client.name, 'freya')
        self.assertIn('XSYNC_TUNE=jobs=4', argv[:argv.index('--')])
        self.assertTrue(any('XSYNC_TUNE=jobs=1,write_chunk=262144' in word for word in argv if word.startswith('--rsync-path=')))
        one_sided = dict(self.XS, tune={'sender': 'jobs=2'})
        _, _, argv, _ = agent.transfer_command(one_sided, self.CELL, self.hosts(), 'run1', 'tag')
        self.assertFalse(any('XSYNC_TUNE' in word for word in argv if word.startswith('--rsync-path=')))
        self.assertFalse(any('XSYNC_METRICS' in word for word in argv))

    def test_measure_passes_variables_to_its_child(self):
        with tempfile.TemporaryDirectory() as directory:
            metrics = pathlib.Path(directory) / 'm.json'
            done = subprocess.run([sys.executable, str(HERE.parent / 'measure.py'), '--metrics', str(metrics),
                                   '--env', 'XSYNC_TUNE=jobs=1,pipe_size=4096', '--', 'sh', '-c',
                                   'printf %s "$XSYNC_TUNE"; test -n "$PATH"'], capture_output=True, text=True)
            self.assertEqual((done.returncode, done.stdout), (0, 'jobs=1,pipe_size=4096'))
            self.assertEqual(json.loads(metrics.read_text())['returncode'], 0)
            bad = subprocess.run([sys.executable, str(HERE.parent / 'measure.py'), '--metrics', str(metrics),
                                  '--env', 'NOVALUE', '--', 'true'], capture_output=True, text=True)
            self.assertEqual(bad.returncode, 2)

    def test_a_peer_looked_up_once_is_reached_by_address_with_its_name_for_the_host_key(self):
        addresses = {'neo>freya': '192.168.1.156'}
        _, _, argv, _ = agent.transfer_command(self.XS, self.CELL, self.hosts(), 'run1', 'tag', addresses)
        self.assertEqual(argv[-1], 'u@192.168.1.156:/f/work/run1/tiny-one.fresh.neo-freya.sender.warm/xs/')
        rsh = argv[argv.index('-e') + 1]
        self.assertEqual(rsh, agent.RSH + ' -v -S none -E /n/work/run1/logs/tag.ssh -oHostKeyAlias=freya.local')
        # A pull is started by freya, which has no address recorded for neo: it uses the name.
        _, _, argv, _ = agent.transfer_command(self.XS, dict(self.CELL, client='receiver'), self.hosts(), 'run1', 'tag', addresses)
        self.assertEqual(argv[-2], 'u@neo.local:/n/corpora/tiny-one/')
        self.assertNotIn('HostKeyAlias', argv[argv.index('-e') + 1])

    def test_injected_delay_sleeps_inside_the_measured_command(self):
        arm = dict(self.XS, delay_s={self.CELL['id']: 0.25})
        _, _, argv, _ = agent.transfer_command(arm, self.CELL, self.hosts(), 'run1', 'tag')
        start = argv.index('--') + 1
        self.assertEqual(argv[start:start + 6], ['sh', '-c', 'sleep "$0"; exec "$@"', '0.2500', '/n/bin/xs-r', '-a'])
        _, _, plain, _ = agent.transfer_command(self.XS, self.CELL, self.hosts(), 'run1', 'tag')
        self.assertNotIn('sh', plain)

    def test_an_arm_can_add_ssh_options(self):
        arm = dict(self.XS, ssh_options=['-c', 'aes128-gcm@openssh.com'])
        _, _, argv, _ = agent.transfer_command(arm, self.CELL, self.hosts(), 'run1', 'tag')
        self.assertEqual(argv[argv.index('-e') + 1], agent.RSH + ' -v -S none -E /n/work/run1/logs/tag.ssh -c aes128-gcm@openssh.com')
        _, _, plain, _ = agent.transfer_command(self.XS, self.CELL, self.hosts(), 'run1', 'tag')
        self.assertEqual(plain[plain.index('-e') + 1], agent.RSH + ' -v -S none -E /n/work/run1/logs/tag.ssh')

    def test_an_arm_can_choose_which_end_starts(self):
        cell = dict(self.CELL, client='arm')
        push, _, _, _ = agent.transfer_command(dict(self.XS, client='sender'), cell, self.hosts(), 'run1', 'tag')
        pull, _, argv, _ = agent.transfer_command(dict(self.XS, client='receiver'), cell, self.hosts(), 'run1', 'tag')
        self.assertEqual((push.name, pull.name), ('neo', 'freya'))
        self.assertTrue(argv[-2].startswith('u@neo.local:'))
        self.assertEqual(agent.client_role(self.XS, self.CELL), 'sender')

    def test_pull_runs_on_the_receiver(self):
        cell = dict(self.CELL, client='receiver')
        client, peer, argv, _ = agent.transfer_command(self.RSYNC, cell, self.hosts(), 'run1', 'tag')
        self.assertEqual((client.name, peer.name), ('freya', 'neo'))
        self.assertNotIn('--no-fallback', argv)
        self.assertEqual(argv[-2:], ['u@neo.local:/n/corpora/tiny-one/',
                                     '/f/work/run1/tiny-one.fresh.neo-freya.sender.warm/rsync/'])
        self.assertIn('--rsync-path=python3 /n/bin/measure.py --metrics /n/work/run1/logs/tag.peer.json -- rsync', argv)

    def test_work_paths_stay_inside_the_owned_directory(self):
        host = self.hosts()['freya']
        self.assertEqual(agent.work_path(host, 'run1', 'cell.a', 'xs'), '/f/work/run1/cell.a/xs')
        for parts in (('..',), ('a/b',), ('',), ('-rf',), ('run1', '..')):
            with self.assertRaises(ValueError, msg=parts):
                agent.work_path(host, *parts)

    def test_remote_scripts_run_under_sh_whatever_the_login_shell(self):
        seen = []
        original = agent.subprocess.run
        agent.subprocess.run = lambda argv, **options: seen.append(argv) or subprocess.CompletedProcess(argv, 0, '', '')
        try:
            self.hosts()['freya'].shell('for f in a b; do echo "$f"; done')
            self.hosts()['neo'].shell('true')
        finally:
            agent.subprocess.run = original
        self.assertEqual(seen[0][-1], """sh -c 'for f in a b; do echo "$f"; done'""")
        self.assertEqual(seen[1], ['sh', '-c', 'true'])

    def test_macos_endpoint_syncs_everything(self):
        spec = {'ssh': 'u@mac.local', 'root': '/m', 'interface': 'en8', 'system': 'Darwin'}
        self.assertEqual(agent.Host('mac', spec, True).sync_argv('/m/work'), ['sync'])
        self.assertEqual(self.hosts()['neo'].sync_argv('/n/work'), ['sync', '-f', '/n/work'])

    def test_stats_are_parsed(self):
        text = ('\nNumber of files: 10,103 (reg: 10,002, dir: 101)\nNumber of regular files transferred: 10,002\n'
                'Total file size: 578,000 bytes\nTotal bytes sent: 1,234\nTotal bytes received: 56\n'
                'File list generation time: 0.001 seconds\n\nsent 1,234 bytes  received 56 bytes  2.00 bytes/sec\n')
        self.assertEqual(agent.parse_stats(text), {
            'number_of_files': 10103, 'number_of_regular_files_transferred': 10002, 'total_file_size': 578000,
            'total_bytes_sent': 1234, 'total_bytes_received': 56, 'file_list_generation_time': 0.001})

    def test_gates(self):
        host = self.hosts()['neo']
        idle = {'cpu_jiffies': ['cpu  100 0 100 1000 0 0 0 0 0 0'], 'memory': {'Dirty': 0, 'Writeback': 0},
                'temp_millic': {'cpu-thermal': 50000}, 'throttled': '0x0'}
        later = lambda **changes: {**idle, 'cpu_jiffies': ['cpu  101 0 101 1098 0 0 0 0 0 0'], **changes}
        self.assertAlmostEqual(agent.busy_fraction(idle['cpu_jiffies'][0], later()['cpu_jiffies'][0]), 0.02)
        self.assertIsNone(agent.gate_problem(host, idle, later()))
        self.assertIn('busy', agent.gate_problem(host, idle, later(cpu_jiffies=['cpu  150 0 150 1000 0 0 0 0 0 0'])))
        self.assertIn('dirty', agent.gate_problem(host, idle, later(memory={'Dirty': 64 << 20, 'Writeback': 0})))
        self.assertIn('at 81 C', agent.gate_problem(host, idle, later(temp_millic={'cpu-thermal': 81000})))
        self.assertIn('throttled', agent.gate_problem(host, idle, later(throttled='0x4')))

    def test_throttling_during_a_sample_voids_it(self):
        host = self.hosts()['neo']
        self.assertIsNone(agent.throttle_problem(host, {'throttled': '0x50000'}, {'throttled': '0x50000'}))
        self.assertIsNone(agent.throttle_problem(host, {}, {}))
        self.assertIn('throttled during', agent.throttle_problem(host, {'throttled': '0x0'}, {'throttled': '0x40000'}))
        self.assertIn('throttled during', agent.throttle_problem(host, {'throttled': '0x0'}, {'throttled': '0x4'}))


class Statistics(unittest.TestCase):
    def test_t_quantiles_match_tables(self):
        for probability, df, expected in ((0.975, 1, 12.706205), (0.975, 7, 2.364624), (0.975, 11, 2.200985),
                                          (0.975, 30, 2.042272), (0.995, 7, 3.499483), (0.975, 1000, 1.962339)):
            self.assertAlmostEqual(analyze.t_quantile(probability, df), expected, places=5)
        self.assertAlmostEqual(analyze.t_cdf(0.0, 5), 0.5)
        self.assertAlmostEqual(analyze.t_cdf(-2.570582, 5), 0.025, places=6)

    def test_signed_rank_distribution_is_exact(self):
        self.assertEqual(analyze.signed_rank_cdf(6)[:3], [1 / 64, 2 / 64, 3 / 64])
        self.assertEqual(analyze.signed_rank_cdf(8)[3], 5 / 256)
        self.assertEqual(analyze.signed_rank_cdf(10)[-1], 1.0)

    def test_hodges_lehmann(self):
        estimate, low, high = analyze.hodges_lehmann([0.05, 0.02, 0.08, 0.01, 0.06, 0.03, 0.04, 0.07], 0.05)
        self.assertAlmostEqual(estimate, 0.045)
        self.assertAlmostEqual(low, 0.02)
        self.assertAlmostEqual(high, 0.07)
        self.assertEqual(analyze.hodges_lehmann([0.1, 0.2, 0.3, 0.4, 0.5], 0.05)[1:], (None, None),
                         'five blocks cannot give a 95% interval')
        self.assertIsNotNone(analyze.hodges_lehmann([0.1, 0.2, 0.3, 0.4, 0.5, 0.6], 0.05)[1])

    def test_sign_flip_p_is_exact(self):
        self.assertEqual(analyze.sign_flip_p([0.05, 0.02, 0.08, 0.01, 0.06, 0.03, 0.04, 0.07]), 2 / 256)
        self.assertEqual(analyze.sign_flip_p([1.0, -1.0]), 1.0)
        self.assertEqual(analyze.sign_flip_p([0.3, 0.1, -0.2]), 0.75)
        many = analyze.sign_flip_p([0.01 * (1 + index % 3) for index in range(24)])
        self.assertLess(many, 1e-4, 'sampled above twenty blocks')

    def test_classification_against_delta(self):
        self.assertEqual(analyze.classify(0.90, 0.96, 0.03), 'faster')
        self.assertEqual(analyze.classify(1.04, 1.10, 0.03), 'slower')
        self.assertEqual(analyze.classify(0.98, 1.02, 0.03), 'equivalent')
        self.assertEqual(analyze.classify(0.96, 1.01, 0.03), 'inconclusive')
        self.assertEqual(analyze.classify(0.90, 0.975, 0.03), 'inconclusive', 'real but inside delta')

    def test_comparison_and_minimum_blocks(self):
        steady = [math.log(0.9) + shift for shift in (-.010, .012, -.004, .006, .0, .003, -.008, .009)]
        result = analyze.compare(steady, 0.03)
        self.assertEqual(result['verdict'], 'faster')
        self.assertAlmostEqual(result['ratio'], 0.9009, places=4)
        self.assertLess(result['lo'], result['ratio'])
        self.assertLess(result['hi'], 1 / 1.03)
        self.assertEqual(analyze.compare(steady[:7], 0.03)['verdict'], 'too few blocks')
        self.assertEqual(analyze.compare(steady[:1], 0.03)['verdict'], 'too few blocks')
        wild = steady[:7] + [math.log(3.0)]  # one block three times slower
        self.assertEqual(analyze.compare(wild, 0.03)['verdict'], 'inconclusive')

    def test_holm(self):
        for found, expected in zip(analyze.holm([0.01, 0.04, 0.03, 0.005]), [0.03, 0.06, 0.06, 0.02]):
            self.assertAlmostEqual(found, expected)
        self.assertEqual(analyze.holm([0.5, 0.9]), [1.0, 1.0])

    def test_block_counts_match_the_plan(self):
        self.assertEqual([analyze.blocks_needed(sigma, delta) for sigma, delta in
                          ((0.02, 0.02), (0.05, 0.03), (0.10, 0.05), (0.20, 0.10), (0.02, 0.10))],
                         [10, 25, 35, 37, 8])
        self.assertGreater(analyze.blocks_for_equivalence(0.05, 0.03), analyze.blocks_needed(0.05, 0.03))


class Analysis(unittest.TestCase):
    """A whole synthetic experiment through load, analyse, write and render."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.experiment = pathlib.Path(self.tmp.name) / 'E98'

    def run_directory(self, run_id, ratios, kind='confirmatory', void_last=False):
        directory = self.experiment / run_id
        directory.mkdir(parents=True)
        cell = {'id': 'c1', 'corpus': 'small-flat', 'scenario': 'fresh', 'sender': 'neo', 'receiver': 'freya',
                'client': 'sender', 'link': 'lan', 'cache': 'warm'}
        (directory / 'plan.json').write_text(json.dumps({
            'experiment': 'E98', 'run_id': run_id, 'spec_sha256': 's', 'kind': kind, 'hypothesis': 'h',
            'primary': 'wall_s', 'control': 'rsync', 'delta': 0.03, 'cells': [cell],
            'arms': [{'name': 'rsync'}, {'name': 'xs'}]}))
        samples, blocks = [], []
        for number, ratio in enumerate(ratios):
            valid = not (void_last and number == len(ratios) - 1)
            base = 10.0 * (1 + 0.2 * (number % 3))  # drift between blocks, shared by both arms
            for arm, wall in (('rsync', base), ('xs', base * ratio)):
                ends = {'user_seconds': 1.0, 'system_seconds': 1.0, 'max_rss_bytes': 1 << 20}
                samples.append({'run_id': run_id, 'cell_id': 'c1', 'block': number, 'attempt': 0, 'arm': arm,
                                'valid': valid, 'wall_s': wall, 'durable_s': wall + 1.0, 'client': ends, 'peer': ends,
                                'stats': {'total_bytes_sent': 10, 'total_bytes_received': 1}})
            blocks.append({'cell_id': 'c1', 'block': number, 'attempt': 0, 'valid': valid,
                           'void_reason': None if valid else 'neo throttled during the sample'})
        (directory / 'samples.jsonl').write_text(''.join(json.dumps(sample) + '\n' for sample in samples))
        (directory / 'blocks.jsonl').write_text(''.join(json.dumps(block) + '\n' for block in blocks))

    RATIOS = (0.90, 0.91, 0.89, 0.905, 0.895, 0.90, 0.91, 0.89, 0.90, 0.905)

    def test_drift_cancels_and_blocks_pool_across_runs(self):
        self.run_directory('r1', self.RATIOS[:5])
        self.run_directory('r2', self.RATIOS[5:])
        result = analyze.analyse(analyze.run_directories(self.experiment))
        row = next(row for row in result['effects'] if row['primary'])
        self.assertEqual((row['n_blocks'], row['verdict'], row['corpus'], row['link']), (10, 'faster', 'small-flat', 'lan'))
        self.assertAlmostEqual(row['ratio'], 0.9005, places=3)
        self.assertLess(row['hi'] - row['lo'], 0.02, 'a 20% drift between blocks must not widen the interval')
        self.assertAlmostEqual(row['err_plus'], row['hi'] - row['ratio'])
        self.assertEqual(row['p_holm'], row['p'])
        self.assertEqual(len(result['pairs']), 10)
        self.assertEqual({row['verdict'] for row in result['effects'] if not row['primary']}, {'descriptive'})
        absolute = {row['arm']: row for row in result['absolutes'] if row['metric'] == 'wall_s'}
        self.assertGreater(absolute['rsync']['geomean'], absolute['xs']['geomean'])

    def test_ssh_drift_has_separate_cohorts_and_requires_a_declared_comparison(self):
        self.run_directory('r1', self.RATIOS[:4])
        path = self.experiment / 'r1' / 'samples.jsonl'
        samples = analyze.records(path)
        for row in samples:
            if row['block'] != 0:
                kex = 'hybrid' if row['block'] == 1 or row['arm'] == 'xs' else 'classical'
                row['transport'] = {'kind': 'ssh', 'key_exchanges': [kex]}
                if row['block'] == 3:
                    row['expected_kex'] = kex
        path.write_text(''.join(json.dumps(row) + '\n' for row in samples))
        results = analyze.analyse([path.parent])
        pairs = results['pairs']
        self.assertEqual({row['block'] for row in pairs}, {0, 1, 3})
        self.assertEqual(len({row['cell_id'] for row in pairs}), 3)
        self.assertIn('rsync=classical, xs=hybrid', {row['ssh_exchanges'] for row in pairs})
        self.assertEqual(results['summary']['incompatible_ssh_pairs'], 1)
        self.assertIn('## SSH exchanges', report.render(results))

    def test_another_arm_can_be_the_control(self):
        self.run_directory('r1', self.RATIOS)
        result = analyze.analyse(analyze.run_directories(self.experiment), control='xs')
        row = next(row for row in result['effects'] if row['primary'])
        self.assertEqual((row['arm'], row['control']), ('rsync', 'xs'))
        self.assertAlmostEqual(row['ratio'], 1 / 0.9005, places=2)
        self.assertEqual(analyze.output_name('analysis', 'xs'), 'analysis-vs-xs')
        with self.assertRaises(SystemExit):
            analyze.analyse(analyze.run_directories(self.experiment), control='absent')

    def test_void_blocks_are_excluded_and_reported(self):
        self.run_directory('r1', self.RATIOS + (5.0,), void_last=True)
        result = analyze.analyse(analyze.run_directories(self.experiment))
        row = next(row for row in result['effects'] if row['primary'])
        self.assertEqual(row['n_blocks'], 10)
        self.assertEqual(result['summary']['void_attempts'], 1)
        self.assertIn('neo throttled during the sample', result['summary']['void_reasons'])

    def test_tables_and_report_are_written(self):
        self.run_directory('r1', self.RATIOS)
        result = analyze.analyse(analyze.run_directories(self.experiment))
        analyze.write(result, self.experiment / 'analysis')
        header = (self.experiment / 'analysis' / 'effects.csv').read_text().splitlines()[0].split(',')
        for column in ('corpus', 'scenario', 'sender', 'receiver', 'client', 'link', 'cache', 'arm', 'ratio', 'lo',
                       'hi', 'err_minus', 'err_plus', 'n_blocks', 'p', 'p_holm', 'verdict'):
            self.assertIn(column, header)
        text = report.render(result)
        self.assertIn('| `c1` | xs | 10 | 0.900 [', text)
        self.assertIn('faster', text)
        self.assertIn('p (Holm)', text)
        self.run_directory('r2', self.RATIOS[:3], kind='screening')
        few = report.render(analyze.analyse([self.experiment / 'r2']))
        self.assertIn('estimates only, no verdict', few)
        self.assertIn('nothing here is a claim', few)


class ContinuousRunner(unittest.TestCase):
    """runner.py with a stand-in agent that holds the hosts' lock for a moment, as the real one does."""

    STUB = ("import fcntl, json, pathlib, sys, time\n"
            "plan = pathlib.Path(sys.argv[1])\n"
            "lock = open(plan.parent.parent / '.lock', 'a+'); fcntl.flock(lock, fcntl.LOCK_EX)\n"
            "name = plan.parent.name\n"
            "with open(plan.parent.parent / 'order.txt', 'a') as order: order.write(name + ' ' + pathlib.Path(__file__).parent.name + '\\n')\n"
            "if name.startswith('dies'): (plan.parent / 'status.json').write_text('{\"state\": \"running\"}'); sys.exit(9)\n"
            "time.sleep(json.loads(plan.read_text()).get('takes', 0.3))\n"
            "if name.startswith('broken'): sys.exit(3)\n"
            "(plan.parent / 'status.json').write_text(json.dumps({'state': 'complete', 'utc': __import__('datetime')."
            "datetime.now(__import__('datetime').timezone.utc).isoformat()}))\n")

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = pathlib.Path(self.tmp.name)
        self.runs = self.root / 'runs'
        self.runs.mkdir()
        for place in ('bin', 'lib/b1'):
            (self.root / place).mkdir(parents=True)
            (self.root / place / 'agent.py').write_text(self.STUB)
        self.processes = []

    def tearDown(self):
        for process in self.processes:
            if process.poll() is None:
                process.kill()
            process.wait()

    def add(self, *names, to='backlog.txt', **plan):
        for name in names:
            (self.runs / name).mkdir()
            (self.runs / name / 'plan.json').write_text(json.dumps(plan))
        with open(self.runs / to, 'a') as stream:
            stream.write(''.join(name + '\n' for name in names))

    def control(self, **settings):
        (self.runs / 'control.json').write_text(json.dumps(settings))

    def start(self, *arguments):
        process = subprocess.Popen([sys.executable, str(HERE / 'runner.py'), '--root', str(self.root), *arguments],
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.processes.append(process)
        return process

    def status(self):
        try:
            return json.loads((self.runs / 'runner-status.json').read_text())
        except (OSError, ValueError):
            return {}

    def until(self, condition, seconds=20, message='the runner did not get there'):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if condition(self.status()):
                return self.status()
            time.sleep(0.1)
        self.fail(f'{message}: {self.status()}')

    def order(self):
        try:
            return [line.split()[0] for line in (self.runs / 'order.txt').read_text().splitlines()]
        except OSError:
            return []

    def test_works_through_the_backlog_and_keeps_going(self):
        self.control(retries=0)
        self.add('first', 'broken', 'last')
        self.add('ghost')
        (self.runs / 'ghost' / 'plan.json').unlink()
        self.add('done')
        (self.runs / 'done' / 'status.json').write_text('{"state": "complete"}')
        runner_process = self.start()
        status = self.until(lambda s: s.get('state') == 'idle' and len(s.get('recent', [])) == 3)
        self.assertEqual(self.order(), ['first', 'broken', 'last'], 'in order, skipping what has no plan or has run')
        recent = {entry['run']: entry for entry in status['recent']}
        self.assertEqual((recent['broken']['state'], recent['broken']['exit']), ('failed', 3))
        self.assertEqual(recent['last']['state'], 'complete', 'a failed run must not stop the queue')
        self.assertEqual(status['consecutive_failures'], 0)
        # It does not finish: a run added later is picked up.
        self.add('later')
        self.until(lambda s: any(entry['run'] == 'later' for entry in s.get('recent', [])), 45)
        self.assertIsNone(runner_process.poll())
        runner_process.terminate()
        self.assertEqual(runner_process.wait(timeout=10), 0)
        self.assertEqual(self.status()['state'], 'stopped')

    def test_a_plan_runs_under_the_agent_of_its_own_bundle(self):
        self.add('old')
        self.add('new', bundle='b1')
        self.start()
        self.until(lambda s: len(s.get('recent', [])) == 2)
        self.assertEqual((self.runs / 'order.txt').read_text().split(), ['old', 'bin', 'new', 'b1'])

    def test_a_sentinel_is_due_at_its_interval_whatever_is_waiting(self):
        self.control(standing_every_s=1.5)
        self.add('q1', 'q2', 'q3', 'q4', 'q5', 'q6', takes=0.5)
        self.add('s1', 's2', to='standing.txt', takes=0.1)
        self.start()
        self.until(lambda s: len(s.get('recent', [])) == 8)
        order = self.order()
        self.assertEqual(order[0], 's1', 'a sentinel that has never run is due at once')
        self.assertLess(order.index('s2'), order.index('q6'), 'the next one does not wait for the backlog to empty')
        self.assertGreater(order.index('s2'), 1, 'nor does it run before its interval')
        lanes = {entry['run']: entry['lane'] for entry in self.status()['recent']}
        self.assertEqual((lanes['s1'], lanes['q1']), ('standing', 'queue'))

    def test_a_run_that_would_overspend_a_drive_is_passed_over(self):
        self.control(write_budget={'freya': 100})
        self.add('heavy1', writes={'freya': 80, 'neo': 5000})
        self.add('heavy2', writes={'freya': 80})
        self.add('light', writes={'freya': 15})
        self.start()
        status = self.until(lambda s: s.get('state') == 'waiting for the write budget')
        self.assertEqual(self.order(), ['heavy1', 'light'], 'neo has no limit; heavy2 must wait for freya')
        self.assertEqual(status['written_24h'], {'freya': 95, 'neo': 5000})
        self.assertEqual(status['queue_pending'], 1)

    def test_budget_arithmetic(self):
        self.assertTrue(runner.fits({'writes': {'freya': 500}}, {}, {'freya': 100}), 'an oversized run needs an empty day')
        self.assertFalse(runner.fits({'writes': {'freya': 500}}, {'freya': 1}, {'freya': 100}))
        self.assertTrue(runner.fits({'writes': {'freya': 0}}, {'freya': 100}, {'freya': 100}), 'a run that writes nothing always fits')
        self.assertTrue(runner.fits({}, {'freya': 100}, {'freya': 100}), 'a plan made before budgets is not held back')
        now = time.time()
        (self.runs / 'writes.jsonl').write_text(''.join(json.dumps({'epoch': moment, 'bytes': {'freya': 10}}) + '\n'
                                                        for moment in (now - 90000, now - 80000, now - 5)) + 'not json\n')
        self.assertEqual(runner.written(self.runs, now), {'freya': 20}, 'only the last 24 hours count')

    def test_three_failures_in_a_row_halt_it_until_someone_resumes(self):
        self.control(halt_after=2, retries=0)
        self.add('broken1', 'broken2', 'spared')
        self.start()
        status = self.until(lambda s: s.get('state') == 'halted')
        self.assertEqual(self.order(), ['broken1', 'broken2'])
        self.assertEqual(status['consecutive_failures'], 2)
        (self.runs / '.resume').touch()
        self.until(lambda s: any(entry['run'] == 'spared' for entry in s.get('recent', [])), 45)

    def test_a_run_that_failed_before_any_sample_is_tried_again(self):
        self.control(retries=2, halt_after=10)
        self.add('broken', 'after')
        self.start()
        status = self.until(lambda s: len(s.get('recent', [])) == 4)
        self.assertEqual(self.order(), ['broken', 'broken', 'broken', 'after'], 'two retries, then it stays failed')
        self.assertEqual([entry.get('requeued') for entry in status['recent']], [True, True, False, False])
        self.assertEqual(len(list((self.runs / 'broken').glob('status.attempt-*.json'))), 2)

    def test_a_run_with_samples_is_not_tried_again(self):
        self.control(retries=2, halt_after=10)
        self.add('broken')
        (self.runs / 'broken' / 'samples.jsonl').write_text('{"valid": true}\n')
        self.start()
        self.until(lambda s: len(s.get('recent', [])) == 1 and s.get('state') == 'idle')
        self.assertEqual(self.order(), ['broken'])

    def test_a_halt_lifts_itself_after_the_cool_down(self):
        self.control(halt_after=1, retries=0, halt_cooldown_s=2)
        self.add('broken1', 'spared')
        self.start()
        self.until(lambda s: s.get('state') == 'halted')
        self.until(lambda s: any(entry['run'] == 'spared' for entry in s.get('recent', [])), 30)
        self.assertEqual(self.order(), ['broken1', 'spared'])

    def test_runs_left_unfinished_by_a_dead_runner_are_settled_on_start(self):
        self.add('measured', 'unmeasured', 'next')
        for name in ('measured', 'unmeasured'):
            (self.runs / name / 'status.json').write_text('{"state": "running"}')
        (self.runs / 'measured' / 'samples.jsonl').write_text('{"valid": true}\n{"valid": true}\n')
        self.start()
        self.until(lambda s: len([entry for entry in s.get('recent', []) if entry.get('lane')]) == 2)
        self.assertEqual(json.loads((self.runs / 'measured' / 'status.json').read_text())['state'], 'interrupted')
        self.assertEqual(self.order(), ['unmeasured', 'next'], 'the run with no samples starts again; the other keeps its data')

    def test_a_maintenance_job_runs_its_steps_in_order_under_the_lock(self):
        (self.runs / 'gen').mkdir()
        out = self.root / 'job-out.txt'
        steps = [{'host': 'here', 'local': True, 'command': f'echo one >> {out}'},
                 {'host': 'here', 'local': True, 'command': f'echo two >> {out}'}]
        (self.runs / 'gen' / 'job.json').write_text(json.dumps({'steps': steps}))
        (self.runs / 'bad').mkdir()
        (self.runs / 'bad' / 'job.json').write_text(json.dumps({'steps': [
            {'host': 'here', 'local': True, 'command': 'exit 4'}, {'host': 'here', 'local': True, 'command': f'echo never >> {out}'}]}))
        with open(self.runs / 'backlog.txt', 'a') as stream:
            stream.write('gen\nbad\n')
        self.add('after')
        self.start()
        status = self.until(lambda s: len(s.get('recent', [])) == 3)
        self.assertEqual(out.read_text().split(), ['one', 'two'])
        self.assertEqual([entry['state'] for entry in status['recent']], ['complete', 'failed', 'complete'])
        self.assertTrue((self.runs / 'gen' / 'job.log').exists())

    def test_a_run_outside_its_hours_is_passed_over_until_they_come(self):
        hour = time.localtime().tm_hour
        self.add('night', hours=[(hour + 3) % 24, (hour + 5) % 24])
        self.add('day', hours=[hour, (hour + 1) % 24])
        self.add('any')
        self.start()
        status = self.until(lambda s: len(s.get('recent', [])) == 2 and s.get('state') == "waiting for a run's hours")
        self.assertEqual(self.order(), ['day', 'any'])
        self.assertEqual(status['queue_pending'], 1)
        wrap = {'hours': [22, 7]}
        at = lambda h: time.mktime((2026, 10, 16, h, 30, 0, 0, 0, -1))
        self.assertTrue(runner.in_hours(wrap, at(23)) and runner.in_hours(wrap, at(3)))
        self.assertFalse(runner.in_hours(wrap, at(7)) or runner.in_hours(wrap, at(12)))
        self.assertTrue(runner.in_hours({}, at(12)))

    def test_pause_holds_the_next_run(self):
        (self.runs / '.pause').touch()
        self.add('held')
        self.start()
        self.until(lambda s: s.get('state') == 'paused')
        time.sleep(1.0)
        self.assertEqual(self.order(), [])
        (self.runs / '.pause').unlink()
        self.until(lambda s: len(s.get('recent', [])) == 1, 30)

    def test_an_agent_that_dies_is_recorded_and_not_run_again(self):
        self.control(retries=0)
        self.add('dies', 'after')
        self.start()
        status = self.until(lambda s: len(s.get('recent', [])) == 2)
        self.assertEqual(status['recent'][0]['state'], 'failed')
        self.assertEqual(json.loads((self.runs / 'dies' / 'status.json').read_text())['state'], 'failed')
        self.assertEqual(self.order(), ['dies', 'after'])

    def test_waits_for_a_run_started_by_hand(self):
        self.add('after')
        holder = subprocess.Popen([sys.executable, '-c', 'import fcntl,sys,time; f=open(sys.argv[1],"a+"); '
                                   'fcntl.flock(f,fcntl.LOCK_EX); print("held",flush=True); time.sleep(2.5)',
                                   str(self.runs / '.lock')], stdout=subprocess.PIPE, text=True)
        self.processes.append(holder)
        self.addCleanup(holder.stdout.close)
        holder.stdout.readline()
        started = time.monotonic()
        self.start()
        self.until(lambda s: s.get('state') == 'waiting for a running experiment')
        self.until(lambda s: len(s.get('recent', [])) == 1)
        self.assertGreater(time.monotonic() - started, 2.0)

    def test_a_newer_runner_takes_over_without_disturbing_the_run(self):
        self.add('long', takes=3.0)
        self.add('next')
        old = self.start()
        self.until(lambda s: s.get('state') == 'running')
        old.send_signal(signal.SIGUSR1)
        self.assertEqual(old.wait(timeout=10), 0)
        self.assertEqual(self.status()['state'], 'detached')
        self.assertFalse((self.runs / 'long' / 'status.json').exists(), 'the run is still going')
        self.start()  # waits for the old one's run, never starts it twice, then carries on
        self.until(lambda s: any(entry['run'] == 'next' for entry in s.get('recent', [])), 40)
        self.assertEqual(self.order(), ['long', 'next'])
        self.assertEqual(json.loads((self.runs / 'long' / 'status.json').read_text())['state'], 'complete')

    def test_only_one_runner_works_a_root(self):
        self.start()
        self.until(lambda s: s.get('state') == 'idle')
        second = subprocess.run([sys.executable, '-c', 'import sys,runner,time; runner.time.sleep=lambda s: None; '
                                 'runner.main(["--root", sys.argv[1]])', str(self.root)],
                                capture_output=True, text=True, cwd=HERE, timeout=30)
        self.assertIn('another runner is working this root', second.stderr)

    def test_not_before_delays_the_first_run(self):
        self.add('first')
        moment = (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=2)).isoformat()
        started = time.monotonic()
        self.start('--not-before', moment)
        self.until(lambda s: s.get('state') == 'waiting to begin')
        self.until(lambda s: len(s.get('recent', [])) == 1)
        self.assertGreater(time.monotonic() - started, 1.8)


class HelperArguments(unittest.TestCase):
    """Bad arguments are rejected before anything is done, whoever calls."""

    def run_helper(self, *arguments):
        return subprocess.run(['sh', str(HELPER), *arguments], capture_output=True, text=True, timeout=20)

    def test_malformed_requests_are_usage_errors(self):
        for arguments in ((), ('bogus',), ('status', 'extra'), ('governor', 'fast'), ('netem',),
                          ('netem', 'set', '5', '0'), ('netem', 'set', '5', '0', '10', 'eth1'),
                          ('netem', 'set', 'x', '0', '10'), ('netem', 'set', '-5', '0', '10'),
                          ('netem', 'set', '5; reboot', '0', '10'), ('netem', 'set', '5', '101', '10'),
                          ('netem', 'set', '5', '1.234', '10'), ('netem', 'set', '5', '0', '0'),
                          ('netem', 'set', '5', '0', '3601'), ('netem', 'set', '1001', '0', '10'),
                          ('netem', 'clear', 'eth1'), ('mount-scratch', '/dev/sda1'), ('trim-scratch', '/'),
                          ('drop-caches', '1')):
            result = self.run_helper(*arguments)
            self.assertEqual(result.returncode, 2, arguments)
            self.assertEqual(result.stdout, '', arguments)

    @unittest.skipIf(os.geteuid() == 0, 'as root these would act on this machine')
    def test_valid_requests_need_root(self):
        for arguments in (('drop-caches',), ('governor', 'performance'), ('governor', 'restore'),
                          ('netem', 'set', '20', '0.5', '60'), ('netem', 'clear'), ('mount-scratch',),
                          ('trim-scratch',)):
            result = self.run_helper(*arguments)
            self.assertEqual(result.returncode, 4, arguments)
            self.assertIn('must run as root', result.stderr)

    def test_status_never_needs_root(self):
        result = self.run_helper('status')
        self.assertEqual(result.returncode, 0)
        self.assertIn('version=3', result.stdout)


class ConductTest(unittest.TestCase):
    """Decision-tree rules read effects the way the dashboard shows them: speed = 1 / ratio."""

    @staticmethod
    def effect(arm, corpus, ratio, verdict, lo=None, hi=None):
        return {'arm': arm, 'corpus': corpus, 'sender': 'mac', 'receiver': 'mars', 'scenario': 'fresh', 'cache': 'warm',
                'ratio': ratio, 'lo': lo, 'hi': hi, 'verdict': verdict, 'metric': 'durable_s', 'primary': True, 'delta': 0.03}

    def test_any_and_all(self):
        effects = [self.effect('eager', 'small-flat', 0.8, 'faster', 0.75, 0.85), self.effect('eager', 'small-deep', 1.0, 'equivalent')]
        self.assertTrue(conduct.holds({'arm': 'eager', 'verdict': 'faster'}, effects, [])[0])
        self.assertFalse(conduct.holds({'arm': 'eager', 'verdict': 'faster', 'all': True}, effects, [])[0])
        self.assertTrue(conduct.holds({'corpus': 'small-*', 'speed_at_least': 1.2}, effects, [])[0])
        self.assertFalse(conduct.holds({'arm': 'other', 'verdict': 'faster'}, effects, [])[0], 'no rows is not a match')
        self.assertTrue(conduct.holds([{'arm': 'eager', 'corpus': 'small-flat', 'verdict': 'faster'},
                                       {'arm': 'eager', 'corpus': 'small-deep', 'speed_below': 1.05}], effects, [])[0])

    def test_six_block_screenings_read_by_interval(self):
        effects = [self.effect('eager', 'small-flat', 0.9, 'too few blocks', 0.85, 0.95),
                   self.effect('eager', 'small-deep', 0.98, 'too few blocks', 0.94, 1.02)]
        self.assertTrue(conduct.holds({'arm': 'eager', 'speed_lo_at_least': 1.03}, effects, [])[0])
        self.assertFalse(conduct.holds({'arm': 'eager', 'speed_lo_at_least': 1.03, 'all': True}, effects, [])[0])
        self.assertEqual([conduct.is_faster(row) for row in effects], [True, False])

    def test_link_use_in_gbps(self):
        absolutes = [{'arm': 'xs', 'corpus': 'large-four', 'sender': 'mac', 'receiver': 'freya', 'geomean': 8.0},
                     {'arm': 'xs', 'corpus': 'large-four', 'sender': 'freya', 'receiver': 'mac', 'geomean': 16.0}]
        # large-four is 8 GiB: 8.0 s is 8.59 Gb/s, 16.0 s is 4.29 Gb/s.
        self.assertTrue(conduct.holds({'arm': 'xs', 'direction': 'mac>freya', 'gbps_at_least': 8}, [], absolutes)[0])
        self.assertFalse(conduct.holds({'arm': 'xs', 'gbps_at_least': 8, 'all': True}, [], absolutes)[0])
        self.assertTrue(conduct.holds({'arm': 'xs', 'direction': 'freya>mac', 'gbps_below': 5}, [], absolutes)[0])

    def test_against_another_experiment(self):
        mine = [{'arm': 'best', 'corpus': 'small-flat', 'sender': 'neo', 'receiver': 'freya-shm', 'scenario': 'fresh',
                 'cache': 'warm', 'geomean': 8.0, 'metric': 'durable_s'}]
        reference = [{**mine[0], 'receiver': 'freya', 'geomean': 10.0}]
        with unittest.mock.patch.object(conduct, 'experiment_directories', return_value=['x']), \
                unittest.mock.patch.object(conduct, 'rows_of', return_value=([], reference)):
            ok, rows = conduct.holds({'against': {'experiment': 'K1'}, 'arm': 'best', 'speed_at_least': 1.2}, [], mine)
            self.assertTrue(ok)
            self.assertAlmostEqual(rows[0]['speed'], 1.25)
            self.assertFalse(conduct.holds({'against': {'experiment': 'K1'}, 'speed_at_least': 1.3}, [], mine)[0])

    def test_promote_writes_a_confirmatory_spec(self):
        with tempfile.TemporaryDirectory() as folder:
            parent = pathlib.Path(folder) / 'parent.toml'
            parent.write_text((HERE.parent / 'experiments' / 'D1-mac-sender-knobs.toml').read_text())
            effects = [self.effect('batch256', 'small-flat', 0.9, 'faster'), self.effect('scan-all', 'small-flat', 0.95, 'faster'),
                       self.effect('scan-all', 'small-deep', 0.96, 'faster'), self.effect('soft256', 'small-deep', 1.0, 'equivalent')]
            with unittest.mock.patch.object(conduct, 'EXPERIMENTS', pathlib.Path(folder)):
                path, text = conduct.promoted_spec({'id': 'T9'}, 'D9', {'id': 'D9-confirm', 'blocks': 12}, parent, effects)
            spec = plan.load_spec(path)
            self.assertEqual(spec['kind'], 'confirmatory')
            self.assertEqual(sorted(spec['arms']), ['scan-all', 'xs-best'], 'the arm faster in the most cells wins')
            self.assertEqual(spec['matrix']['corpus'], ['small-deep', 'small-flat'])
            self.assertEqual(spec['arms']['scan-all']['tune'], {'receiver': 'jobs=4', 'sender': 'scan_workers=10'})
            with unittest.mock.patch.object(conduct, 'EXPERIMENTS', pathlib.Path(folder)):
                selected, _ = conduct.promoted_spec({'id': 'T9'}, 'W', {'id': 'whole-confirm', 'arm': 'batch256', 'all_corpora': True}, parent, effects)
            self.assertEqual(sorted(plan.load_spec(selected)['arms']), ['batch256', 'xs-best'])
            self.assertEqual(plan.load_spec(selected)['matrix']['corpus'], plan.load_spec(parent)['matrix']['corpus'])
            self.assertIsNone(conduct.promoted_spec({'id': 'T9'}, 'D9', {}, parent, effects[3:])[0])

    def test_fill_waits_for_every_branch_then_takes_turns(self):
        tree = {'id': 'T9', 'until': '2999-01-01T00:00Z', 'fill': ['F1', 'F2'], 'nodes': {'A': {}, 'F1': {}, 'F2': {}}}
        queued = []
        conductor = conduct.Conductor({}, lambda entry: None)
        conductor.try_queue = lambda tree, state, name, why: queued.append(name)
        with tempfile.TemporaryDirectory() as folder, unittest.mock.patch.object(conduct, 'STATE', pathlib.Path(folder)):
            state = {'nodes': {'A': {'state': 'queued', 'runs': ['r']}}}
            conductor.fill(tree, state)
            self.assertEqual(queued, [], 'a branch is still running')
            state['nodes']['A']['state'] = 'decided'
            conductor.fill(tree, state)
            conductor.fill(tree, state)
            self.assertEqual(queued, ['F1', 'F2'])
            conductor.fill({**tree, 'until': '2000-01-01T00:00Z'}, state)
            self.assertEqual(queued, ['F1', 'F2'], 'nothing after `until`')

    def test_cut_short_run_continues_with_its_missing_blocks(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = pathlib.Path(folder)
            (folder / 'D9.toml').write_text((HERE.parent / 'experiments' / 'D1-mac-sender-knobs.toml').read_text())
            run = folder / 'run'
            run.mkdir()
            (run / 'blocks.jsonl').write_text('\n'.join(json.dumps({'cell_id': cell, 'block': b, 'valid': True})
                                               for cell, count in (('c1', 2), ('c2', 5)) for b in range(count)) + '\n')
            queued = []
            def enqueue(path, config, seed, front=False):
                queued.append(plan.load_spec(path)['blocks'])
                return {'run_id': 'R2', 'driver': 'mac', 'blocks': [], 'arms': []}
            state = {'nodes': {'N': {'state': 'queued', 'runs': ['R1']}}}
            tree = {'id': 'T9', 'nodes': {'N': {'spec': 'D9.toml'}}}
            with unittest.mock.patch.object(conduct, 'EXPERIMENTS', folder), unittest.mock.patch.object(conduct, 'STATE', folder / 'trees'), \
                    unittest.mock.patch.object(plan, 'find_plan', return_value=(run, {'cells': [{'id': 'c1'}, {'id': 'c2'}]})), \
                    unittest.mock.patch.object(plan, 'enqueue', enqueue):
                self.assertTrue(conduct.Conductor({}, lambda e: None).continue_node(tree, state, 'N'))
            self.assertEqual(queued, [6], 'the cell with the fewest finished blocks (2 of 8) sets how many more')
            self.assertEqual(state['nodes']['N']['runs'], ['R1', 'R2'])
            self.assertEqual(state['nodes']['N']['continued'], ['R2'])

    def test_trees_in_the_repository_load(self):
        for path in conduct.tree_files():
            conduct.load_tree(path)


class CacheWarmTest(unittest.TestCase):
    """The source is read before a block's first sample, then only when it may have left the cache."""

    def runner_with(self, memory):
        reads = []
        host = unittest.mock.Mock(name='mac', root='/r', memory_bytes=lambda: memory)
        host.name = 'mac'
        host.shell = lambda script, **_: reads.append(script)
        fake = unittest.mock.Mock(hosts={'mac': host, 'freya': host}, last_read=None,
                                  plan={'corpora': {'small': {'bytes': 300 << 20}, 'big': {'bytes': 8 << 30}}})
        return fake, reads

    def test_block_reads_once_when_it_fits(self):
        fake, reads = self.runner_with(64 << 30)
        cell = {'id': 'c1', 'sender': 'mac', 'receiver': 'freya', 'cache': 'warm', 'corpus': 'small', 'scenario': 'fresh'}
        warmed = [agent.Run.apply_cache(fake, cell, '/d', {}, 0, 0) for _ in range(3)]
        warmed.append(agent.Run.apply_cache(fake, cell, '/d', {}, 1, 0))  # the next block reads again
        self.assertEqual(warmed, [True, False, False, True])
        self.assertEqual(len(reads), 2)

    def test_corpus_too_big_to_stay_cached_is_read_every_time(self):
        fake, reads = self.runner_with(4 << 30)
        cell = {'id': 'c2', 'sender': 'mac', 'receiver': 'freya', 'cache': 'warm', 'corpus': 'big', 'scenario': 'fresh'}
        warmed = [agent.Run.apply_cache(fake, cell, '/d', {}, 0, 0) for _ in range(3)]
        self.assertEqual(warmed, [True, True, True])


class Controller(unittest.TestCase):
    def test_the_controller_and_its_other_roots_are_local_and_nothing_else(self):
        with unittest.mock.patch.dict(os.environ, {'XSBENCH_CONTROLLER': 'mars'}):
            hosts = preflight.load(HERE / 'hosts.toml')['hosts']
        self.assertEqual(sorted(n for n, h in hosts.items() if h.get('local')), ['mars', 'mars-hdd'])
        with unittest.mock.patch.dict(os.environ, {'XSBENCH_CONTROLLER': 'nowhere'}), self.assertRaises(preflight.ConfigError):
            preflight.load(HERE / 'hosts.toml')
        with unittest.mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop('XSBENCH_CONTROLLER', None)
            # Since 2026-12-09 the controller is freya, which is on no active link: every host is reached by SSH.
            self.assertEqual([n for n, h in preflight.load(HERE / 'hosts.toml')['hosts'].items() if h.get('local')], [])


class PlannerGate(unittest.TestCase):
    """The 6-hourly planner's gate: what it refuses, whatever the model proposed."""

    EVIDENCE = {
        'links': {'neo-local-ssd': {'hosts': ['neo', 'neo-ssd'], 'medium': 'local', 'driver': 'neo-ssd', 'initiator': None}},
        'hosts': {'neo': {'builds': ['21ae6844ed20'], 'corpora': ['tiny-one', 'real-psample']},
                  'neo-ssd': {'builds': ['21ae6844ed20'], 'corpora': []}},
    }

    def setUp(self):
        # The fixtures distinguish a recorded local build from one staged at both peers.
        catalog = {'21ae6844ed20': {'rev12': '21ae6844ed20'}, 'dd6f5121d506': {'rev12': 'dd6f5121d506'}}
        self.enterContext(unittest.mock.patch.object(stage, 'load_build', side_effect=catalog.__getitem__))

    def item(self, **changes):
        base = {'id': 'try it', 'question': 'q', 'hypothesis': 'h', 'why': 'w', 'front': False, 'link': 'neo-local-ssd',
                'corpus': ['tiny-one'], 'scenario': ['fresh'], 'direction': ['neo>neo-ssd'], 'client': 'receiver',
                'cache': ['cold'], 'primary': 'durable_s', 'delta': 0.03, 'blocks': 4, 'control': 'rsync', 'confirm': None,
                'arms': [{'name': 'rsync', 'tool': 'rsync', 'rev': None, 'flags': ['-aH'], 'tune': None, 'writeback': 'default',
                          'verify': 'full', 'streams': None},
                         {'name': 'xs', 'tool': 'xs', 'rev': '21ae6844ed20', 'flags': ['-aH', '-j2'], 'tune': None,
                          'writeback': 'default', 'verify': 'full', 'streams': None}]}
        return dict(base, **changes)

    def test_a_valid_proposal_becomes_a_screening_spec(self):
        spec = planner.build_spec(self.item(), 'neo-ssd', self.EVIDENCE, '01010000')
        self.assertEqual((spec['kind'], spec['id'], spec['control']), ('screening', 'AP01010000-try-it', 'rsync'))
        self.assertEqual(spec['arms']['xs'], {'tool': 'xs', 'rev': '21ae6844ed20', 'flags': ['-aH', '-j2']})
        self.assertEqual(spec['matrix']['client'], ['receiver'])

    def test_the_gate_refuses_what_the_rules_forbid(self):
        arms = self.item()['arms']
        cases = {
            'not an active link': dict(link='lan'),
            'another runner': None,
            'outside the allowlist': dict(arms=[dict(arms[0], flags=['-aH', '--delete']), arms[1]]),
            'not staged': dict(arms=[arms[0], dict(arms[1], rev='dd6f5121d506')]),
            'is not on neo': dict(corpus=['large-four']),
            'blocks must be': dict(blocks=40),
            'control must be': dict(control='nobody'),
            'not allowed': dict(arms=[arms[0], dict(arms[1], tool='shell')]),
        }
        for reason, changes in cases.items():
            with self.subTest(reason), self.assertRaisesRegex(planner.Reject, reason.split(' ')[-1] if reason != 'another runner' else 'not an active link'):
                if changes is None:
                    planner.build_spec(self.item(), 'mac', self.EVIDENCE, '01010000')
                else:
                    planner.build_spec(self.item(**changes), 'neo-ssd', self.EVIDENCE, '01010000')


if __name__ == '__main__':
    unittest.main()
