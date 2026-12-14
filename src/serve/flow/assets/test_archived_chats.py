"""Flow continuation through the helper CLI's Swarm HTTP boundary."""
from __future__ import annotations

import pathlib
import tempfile
import unittest
from urllib.parse import parse_qs, urlsplit

import bridge
import flow_ctl
from flow_clients import SwarmClient
from test_bridge import FakeComposio, FakeGitHub


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.store = bridge.Store(pathlib.Path(tmp.name) / 'state.sqlite')
        self.addCleanup(self.store.close)
        self.review = {'id': 'review', 'archivedAt': 42, 'cwd': tmp.name,
                       'chair_provider': 'codex', 'chair_id': 'thread'}
        self.snapshot = {'sessions': [], 'archived': [self.review], 'agents': {}}
        self.swarm = SwarmClient('http://localhost', '')
        self.swarm._req = self.request
        self.posts = []
        self.reply = 'First review'
        self.title = 'Review PR'
        self.live_pane = False
        self.fail_resume = False
        self.history_after_resume = False

    def request(self, method, path, body=None, **kwargs):
        if path == '/api/snapshot':
            return self.snapshot
        if path == '/api/tree':
            return {'chats': [{'selection': {'chat': s['id']}} for s in self.snapshot['sessions']]}
        if path == '/api/sessions/archived':
            return {'sessions': [dict(s, title=self.title) for s in self.snapshot['archived']]}

        if path.startswith('/api/rows?'):
            if self.history_after_resume:
                self.assertEqual(self.posts[0][0], '/api/chat/resume')
            query = parse_qs(urlsplit(path).query)
            self.assertEqual(query['agent'], ['chair'])
            return {'rows': [{'body': {'kind': 'assistant'}, 'text': self.reply}],
                    'page': {'older_cursor': 'old:0'}}

        self.assertEqual(method, 'POST')
        self.posts.append((path, body))
        if path == '/api/chat/resume':
            if self.fail_resume:
                raise RuntimeError('launch failed')
            return {'ok': True, 'resumed': not self.live_pane}
        return {'ok': True}

    def test_lead_restart_uses_the_automated_resume_path(self):
        self.swarm.resume_chat('lead')
        self.assertEqual(self.posts, [('/api/chat/resume', {'session': 'lead', 'flow_archived': False})])

    def test_recent_archives_and_chair_history(self):
        self.store.set_meta('lead_session_id', 'lead')
        self.review['continuation_of'] = 'previous'
        self.snapshot['sessions'] = [{'id': 'current', 'continuation_of': 'old'}]
        self.snapshot['archived'].extend([{'id': 'lead'}, {'id': 'old'},
                                          {'id': 'missing', 'archivedAt': 1, 'cwd': '/nonexistent'}])

        result = flow_ctl.list_chats(self.store, self.swarm, archived_limit=1)
        self.assertEqual(result['archived_total'], 2)
        self.assertTrue(result['archived_truncated'])
        row, = result['archived_chats']
        self.assertEqual((row['session_id'], row['title'], row['archived_unix_secs']), ('review', 'Review PR', 42))
        self.assertTrue(row['resumable'])
        self.assertFalse(flow_ctl.list_chats(self.store, self.swarm)['archived_chats'][1]['cwd_exists'])
        history = flow_ctl.read_chat(self.swarm, 'review')
        self.assertEqual(history['messages'][0]['text'], self.reply)
        self.assertTrue(history['truncated'])

        self.snapshot['archive_window_full'] = True
        self.assertTrue(flow_ctl.list_chats(self.store, self.swarm, archived_limit=100)['archive_window_full'])

        args = flow_ctl._build_parser().parse_args(['list-chats', '--no-archived'])
        self.assertEqual(flow_ctl._dispatch(args, {}, self.store, self.swarm, None)['archived_chats'], [])
        self.assertEqual(self.posts, [])

    def test_live_archive_needs_no_resume(self):
        # Archived panes are absent from snapshot.agents even when still running.
        self.live_pane = True
        result = self.followup()
        self.assertTrue(result['unarchived'])
        self.assertFalse(result['resumed'])
        self.assertEqual(self.posts[0], ('/api/chat/resume', {'session': 'review', 'flow_archived': True}))
        self.assertEqual(self.posts[1][0], '/api/chat/send')

    def test_legacy_lead_title_excludes_an_untracked_archive(self):
        self.title = 'Flow Lead · acme/demo'
        self.assertEqual(flow_ctl.list_chats(self.store, self.swarm)['archived_chats'], [])
        with self.assertRaises(RuntimeError):
            self.followup()
        self.assertEqual(self.posts, [])

    def followup(self):
        return flow_ctl.followup_chat(
            self.store, self.swarm, session_id='review', source='github_pr',
            item_key='github_pr:42', message_text='Review changes', head_oid='new',
        )

    def test_archived_review_delivers_only_new_reply(self):
        self.store.save_thread(item_key='github_pr:42', source='github_pr', status='replied',
                               swarm_session_id='review', github_head_oid='old')

        self.history_after_resume = True
        result = self.followup()
        thread = self.store.get_thread('github_pr:42')
        self.assertEqual((thread['status'], thread['github_head_oid']), ('open', 'new'))
        self.assertTrue(result['unarchived'] and result['resumed'])
        self.assertEqual(self.posts, [
            ('/api/chat/resume', {'session': 'review', 'flow_archived': True}),
            ('/api/chat/send', {'session': 'review', 'agent': 'orchestrator', 'text': 'Review changes',
                                'flow_followup': True}),
        ])

        self.snapshot['sessions'] = self.snapshot.pop('archived')
        self.snapshot['agents']['review'] = [{'id': 'orchestrator', 'alive': False, 'state': 'done'}]
        config = {'swarm': {'start_timeout_secs': 90}, 'slack': {'draft_dm_channel_id': 'D_SELF'}}
        dm = FakeComposio()
        worker = bridge.Bridge(config, self.store, self.swarm, dm, FakeGitHub(), 'secret')
        self.assertEqual(worker.poll_completions_once(), 0)
        self.assertEqual(self.store.get_thread('github_pr:42')['status'], 'open')
        self.snapshot['agents']['review'][0]['alive'] = True
        self.reply = 'Updated review'
        self.assertEqual(worker.poll_completions_once(), 1)
        self.assertIn(self.reply, dm.sent_slack[0]['text'])

    def test_stopped_active_review_resumes_without_unarchive(self):
        self.snapshot['archived'] = [{'id': 'older-branch', 'continuation_of': 'review'}]
        self.snapshot['sessions'] = [self.review]
        del self.review['archivedAt']
        self.assertFalse(self.followup()['unarchived'])
        self.assertFalse(self.posts[0][1]['flow_archived'])
        self.assertEqual([path for path, _ in self.posts], ['/api/chat/resume', '/api/chat/send'])

    def test_invalid_target_does_not_change_archive_or_send(self):
        for change in [{'cwd': str(self.store.db_path)}, {'chair_id': None}, {'adapter': 'tmux'}, {}]:
            with self.subTest(change=change):
                self.snapshot['archived'] = [dict(self.review, **change)]
                if not change:
                    self.snapshot['sessions'] = [{'id': 'new', 'continuation_of': 'review'}]
                with self.assertRaises(RuntimeError):
                    self.followup()
                self.assertEqual(self.posts, [])

    def test_live_imported_chat_is_not_a_followup_target(self):
        self.snapshot['sessions'] = self.snapshot.pop('archived')
        self.snapshot['agents']['review'] = [{'id': 'orchestrator', 'alive': True}]

        for adapter in ('tmux', None):
            with self.subTest(adapter=adapter):
                self.review['adapter'] = adapter
                row, = flow_ctl.list_chats(self.store, self.swarm)['chats']
                self.assertTrue(row['chair_alive'])
                self.assertFalse(row['resumable'])
                with self.assertRaisesRegex(RuntimeError, 'cannot resume'):
                    self.followup()
                self.assertEqual(self.posts, [])

    def test_live_chat_with_a_missing_folder_requires_a_fresh_chat(self):
        self.review['cwd'] = str(self.store.db_path)
        self.snapshot['sessions'] = self.snapshot.pop('archived')
        self.snapshot['agents']['review'] = [{'id': 'orchestrator', 'alive': True}]
        with self.assertRaises(RuntimeError):
            self.followup()
        self.assertEqual(self.posts, [])

    def test_failed_resume_leaves_rollback_to_server_without_tracking(self):
        self.fail_resume = True
        with self.assertRaisesRegex(RuntimeError, 'launch failed'):
            self.followup()
        self.assertEqual(self.posts, [('/api/chat/resume', {'session': 'review', 'flow_archived': True})])
        self.assertIsNone(self.store.get_thread('github_pr:42'))
