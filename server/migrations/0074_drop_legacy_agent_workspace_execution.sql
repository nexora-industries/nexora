-- Consolidated runtime data: backfill the old Agent-workspace thread state,
-- transcript and event cursor into agent_runtime_* before physically removing
-- the legacy execution tables.
INSERT INTO agent_runtime_threads(id,tenant_id,origin_kind,origin_id,title,created_by,
    summary,summary_before_seq,event_seq,message_seq)
SELECT gen_random_uuid(),s.tenant_id,'workspace_session',s.id,s.title,s.created_by,
       s.summary,s.summary_before_seq,s.event_seq,s.message_seq
FROM agent_workspace_sessions s
WHERE NOT EXISTS (
    SELECT 1 FROM agent_runtime_threads t
    WHERE t.origin_kind='workspace_session' AND t.origin_id=s.id
);

INSERT INTO agent_runtime_messages(id,tenant_id,thread_id,seq,run_id,role,content,status,
    tool_calls,tool_call_id,name,client_id,created_at)
SELECT m.id,m.tenant_id,t.id,m.message_seq,m.run_id,m.role,m.content,m.status,
       m.tool_calls,m.tool_call_id,m.name,m.client_id,m.created_at
FROM agent_workspace_messages m
JOIN agent_runtime_threads t
  ON t.tenant_id=m.tenant_id AND t.origin_kind='workspace_session' AND t.origin_id=m.session_id
ON CONFLICT DO NOTHING;

INSERT INTO agent_runtime_events(tenant_id,thread_id,seq,run_id,type,payload,created_at)
SELECT e.tenant_id,t.id,e.seq,e.run_id,e.type,e.payload,e.created_at
FROM agent_workspace_events e
JOIN agent_runtime_threads t
  ON t.tenant_id=e.tenant_id AND t.origin_kind='workspace_session' AND t.origin_id=e.session_id
ON CONFLICT DO NOTHING;

DROP TABLE agent_workspace_events, agent_workspace_messages, agent_workspace_runs CASCADE;
