#!/usr/bin/env python3
"""Explicit guarded mirror, successful-copy barrier and nonrecursive deletion."""
import errno
import os
import json
import subprocess
import sys
import time
import unittest

import app_test as api
import app_preview_test as preview


class MirrorTests(unittest.TestCase):
    setUpClass=classmethod(api.AppTests.setUpClass.__func__)
    setUp=api.AppTests.setUp
    client=api.AppTests.client
    job=api.AppTests.job
    fault_env=api.AppTests.fault_env
    request=preview.PreviewTests.request
    plan=preview.PreviewTests.plan
    reply=preview.PreviewTests.reply
    wait_marker=preview.PreviewTests.wait_marker

    def test_explicit_guarded_mirror_copies_then_deletes_extra_tree_and_restores_times(self):
        (self.source/'file').write_bytes(b'incoming'); (self.source/'folder').mkdir()
        (self.source/'folder'/'child').write_bytes(b'child'); (self.source/'link').symlink_to('file')
        (self.dest/'file').write_bytes(b'good'); (self.dest/'folder').mkdir(); (self.dest/'folder'/'extra').write_bytes(b'old')
        (self.dest/'extra').mkdir(); (self.dest/'extra'/'child').write_bytes(b'old'); (self.dest/'old-link').symlink_to(self.source)
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        c,result=self.job(view.execution_request('copy')); self.assertEqual(result['status'],'success',c.events)
        self.assertEqual((self.dest/'file').read_bytes(),b'incoming'); self.assertEqual((self.dest/'folder'/'child').read_bytes(),b'child')
        self.assertEqual(os.readlink(self.dest/'link'),'file')
        self.assertFalse((self.dest/'extra').exists()); self.assertFalse((self.dest/'old-link').exists()); self.assertFalse((self.dest/'folder'/'extra').exists())
        for relative in ('','folder'):
            self.assertEqual((self.source/relative).stat().st_mtime_ns,(self.dest/relative).stat().st_mtime_ns)
        summary=next(e for e in c.events if e['type']=='mirror_summary'); self.assertTrue(summary['complete']); self.assertEqual(summary['deleted_items'],'4')
        copy_end=max(i for i,e in enumerate(c.events) if e['type']=='item_result')
        delete_begin=next(i for i,e in enumerate(c.events) if e['type']=='phase' and e['phase']=='deleting_mirror')
        self.assertLess(copy_end,delete_begin)

    def test_copy_failure_preserves_every_extra_and_good_existing_destination(self):
        (self.source/'file').write_bytes(b'incoming'); (self.dest/'file').write_bytes(b'good'); (self.dest/'extra').write_bytes(b'only copy')
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        c,result=self.job(view.execution_request('copy'),self.fault_env(self.dest,XSYNC_FAULT_WRITE_ERROR=str(errno.ENOSPC)))
        self.assertNotEqual(result['status'],'success',c.events)
        self.assertEqual((self.dest/'file').read_bytes(),b'good'); self.assertEqual((self.dest/'extra').read_bytes(),b'only copy')
        self.assertFalse(any(e['type']=='phase' and e['phase']=='deleting_mirror' for e in c.events))

    def test_stale_mirror_guard_fails_before_copy_or_deletion(self):
        (self.source/'file').write_bytes(b'incoming'); (self.dest/'extra').write_bytes(b'only copy')
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        (self.dest/'extra').write_bytes(b'external revision')
        c,result=self.job(view.execution_request('copy')); self.assertNotEqual(result['status'],'success',c.events)
        self.assertEqual((self.dest/'extra').read_bytes(),b'external revision'); self.assertFalse((self.dest/'file').exists())
        self.assertFalse(any(e['type']=='item_discovered' for e in c.events))

    def test_keep_both_directory_preserves_original_contents_and_removes_unrelated_extra(self):
        (self.source/'folder').mkdir(); (self.source/'folder'/'file').write_bytes(b'incoming')
        (self.dest/'folder').mkdir(); (self.dest/'folder'/'old').write_bytes(b'only copy'); (self.dest/'extra').write_bytes(b'old')
        _,result,view=self.plan(self.request('mirror',policy='ask')); self.assertEqual(result['status'],'success')
        c=self.client(); c.send(view.execution_request('copy'))
        while True:
            event=c.read()
            if event['type']=='conflict': self.reply(c,event,'keep_both')
            if event['type']=='result': break
        self.assertEqual(event['status'],'success',c.events); c.proc.wait(timeout=5)
        self.assertEqual((self.dest/'folder'/'old').read_bytes(),b'only copy')
        self.assertEqual((self.dest/'folder (copy 1)'/'file').read_bytes(),b'incoming'); self.assertFalse((self.dest/'extra').exists())

    def test_mirror_requires_explicit_guard_and_rejects_private_partial_options(self):
        request=self.request('mirror'); request.pop('mode'); request['op']='mirror'
        c,result=self.job(request); self.assertEqual(result['status'],'failure',c.events)
        request=self.request('mirror'); request['options']['retain_partials']=True
        _,result,view=self.plan(request); self.assertEqual(result['status'],'success')
        self.assertFalse(view.summary['execution_supported']); self.assertIsNone(view.summary['execution_guard'])
        self.assertEqual(list(self.dest.iterdir()),[])

    def test_source_change_after_file_publication_blocks_all_deletions(self):
        source=self.source/'file'; source.write_bytes(b'incoming'); (self.dest/'extra').write_bytes(b'only copy')
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        marker=self.root/'metadata'; env=self.fault_env(self.dest,XSYNC_FAULT_FUTIMENS_DIRECTORY_ONLY='1',XSYNC_FAULT_FUTIMENS_NOTIFY=str(marker),XSYNC_FAULT_FUTIMENS_DELAY_US='400000')
        c=self.client(env); c.send(view.execution_request('copy')); self.wait_marker(marker,c)
        self.assertEqual((self.dest/'file').read_bytes(),b'incoming'); source.write_bytes(b'new source revision')
        result=c.finish(); self.assertEqual(result['status'],'partial_failure',c.events)
        self.assertEqual((self.dest/'extra').read_bytes(),b'only copy')
        self.assertFalse(any(e['type']=='action_result' and e['operation']=='delete' for e in c.events))

    def test_changed_extra_is_not_deleted_after_copy_completes(self):
        (self.source/'file').write_bytes(b'incoming'); extra=self.dest/'extra'; extra.write_bytes(b'old')
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        marker=self.root/'metadata'; env=self.fault_env(self.dest,XSYNC_FAULT_FUTIMENS_DIRECTORY_ONLY='1',XSYNC_FAULT_FUTIMENS_NOTIFY=str(marker),XSYNC_FAULT_FUTIMENS_DELAY_US='400000')
        c=self.client(env); c.send(view.execution_request('copy')); self.wait_marker(marker,c); extra.write_bytes(b'external revision')
        result=c.finish(); self.assertEqual(result['status'],'partial_failure',c.events); self.assertEqual(extra.read_bytes(),b'external revision')
        self.assertTrue(any(e['type']=='error' and e.get('reason')=='stale_preview' for e in c.events))

    def test_unplanned_destination_entry_is_preserved_and_not_reported_as_complete_mirror(self):
        (self.source/'file').write_bytes(b'incoming'); (self.dest/'extra').write_bytes(b'old')
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        marker=self.root/'metadata'; env=self.fault_env(self.dest,XSYNC_FAULT_FUTIMENS_DIRECTORY_ONLY='1',XSYNC_FAULT_FUTIMENS_NOTIFY=str(marker),XSYNC_FAULT_FUTIMENS_DELAY_US='400000')
        c=self.client(env); c.send(view.execution_request('copy')); self.wait_marker(marker,c); (self.dest/'foreign').write_bytes(b'only copy')
        result=c.finish(); self.assertEqual(result['status'],'partial_failure',c.events)
        self.assertEqual((self.dest/'foreign').read_bytes(),b'only copy')
        self.assertTrue(any(e['type']=='error' and e.get('reason')=='destination_entry_appeared' for e in c.events))

    def test_cancel_after_file_publication_preserves_extras_without_deleting(self):
        (self.source/'file').write_bytes(b'incoming'); (self.dest/'extra').write_bytes(b'only copy')
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        marker=self.root/'metadata'; env=self.fault_env(self.dest,XSYNC_FAULT_FUTIMENS_DIRECTORY_ONLY='1',XSYNC_FAULT_FUTIMENS_NOTIFY=str(marker),XSYNC_FAULT_FUTIMENS_DELAY_US='400000')
        c=self.client(env); c.send(view.execution_request('copy')); self.wait_marker(marker,c); c.send({'id':'cancel','op':'cancel','job_id':'copy'})
        result=c.finish(); self.assertEqual(result['status'],'cancellation',c.events)
        self.assertEqual((self.dest/'extra').read_bytes(),b'only copy')

    def test_skip_scope_preserves_existing_directory_contents(self):
        (self.source/'folder').mkdir(); (self.source/'folder'/'file').write_bytes(b'incoming')
        (self.dest/'folder').mkdir(); (self.dest/'folder'/'old').write_bytes(b'only copy'); (self.dest/'extra').write_bytes(b'old')
        _,result,view=self.plan(self.request('mirror',policy='ask')); self.assertEqual(result['status'],'success')
        self.assertTrue(any(i['action']=='delete' and i['conditional'] for i in view.items))
        c=self.client(); c.send(view.execution_request('copy'))
        while True:
            event=c.read()
            if event['type']=='conflict': self.reply(c,event,'skip')
            if event['type']=='result': break
        self.assertEqual(event['status'],'success',c.events); c.proc.wait(timeout=5)
        self.assertEqual((self.dest/'folder'/'old').read_bytes(),b'only copy'); self.assertFalse((self.dest/'extra').exists())

    def test_reference_cli_requires_token_and_executes_explicit_mirror_without_tty(self):
        (self.source/'file').write_bytes(b'incoming'); (self.dest/'extra').write_bytes(b'old')
        _,result,view=self.plan(self.request('mirror')); self.assertEqual(result['status'],'success')
        done=subprocess.run([sys.executable,str(api.ROOT/'tools/app_client.py'),'--binary',str(api.BINARY),'mirror',str(self.source),str(self.dest),
            '--contents','--on-conflict','replace','--preserve-times','--preserve-permissions','--preview-token',view.summary['token']],
            stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=15)
        self.assertEqual(done.returncode,0,done.stdout+done.stderr)
        events=[json.loads(line) for line in done.stdout.splitlines()]
        self.assertEqual(events[-1]['status'],'success'); self.assertEqual((self.dest/'file').read_bytes(),b'incoming'); self.assertFalse((self.dest/'extra').exists())


if __name__=='__main__': unittest.main()
