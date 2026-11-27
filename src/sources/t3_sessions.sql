-- T3 Code threads, classified the way T3's own sidebar does (see docs/m0/t3-session-classify.sql
-- for the investigation). Read-only against ~/.t3/userdata/statev2.sqlite. Settled threads come
-- back as 'idle:settled' and are dropped by the caller.
WITH t AS (
  SELECT th.thread_id, th.title, th.default_provider, th.updated_at,
         p.workspace_root,
         json_extract(th.payload_json,'$.branch')                 AS branch,
         json_extract(th.payload_json,'$.worktreePath')           AS worktree,
         json_extract(th.payload_json,'$.lastVisitedAt')          AS last_visited,
         json_extract(th.payload_json,'$.settledOverride')        AS settled_override,
         json_extract(th.payload_json,'$.settledAt')              AS settled_at,
         json_extract(th.payload_json,'$.snoozedUntil')           AS snoozed_until,
         json_extract(th.payload_json,'$.lineage.relationshipToParent') AS rel
  FROM orchestration_v2_projection_threads th
  JOIN projection_projects p USING (project_id)
  WHERE th.deleted_at IS NULL AND th.archived_at IS NULL
    AND COALESCE(json_extract(th.payload_json,'$.lineage.relationshipToParent'),'') <> 'subagent'
),
latest_run AS (   -- latest run, skipping idle-compaction (silent) runs and held queued runs
  SELECT r.thread_id, r.status, r.completed_at, r.requested_at,
         ROW_NUMBER() OVER (PARTITION BY r.thread_id ORDER BY r.ordinal DESC) rn
  FROM orchestration_v2_projection_runs r
  LEFT JOIN orchestration_v2_projection_messages m
         ON m.message_id = json_extract(r.payload_json,'$.userMessageId')
  WHERE NOT (r.status='queued' AND json_extract(r.payload_json,'$.queueHeld')=1)
    AND NOT (r.status<>'failed' AND json_extract(m.payload_json,'$.createdBy')='agent'
             AND json_extract(m.payload_json,'$.creationSource')='server')
),
req AS (
  SELECT thread_id,
         SUM(kind NOT IN ('user_input','auth_refresh')) AS pending_approvals,
         SUM(kind = 'user_input')                       AS pending_inputs
  FROM orchestration_v2_projection_runtime_requests
  WHERE status='pending' GROUP BY thread_id
)
SELECT t.thread_id, t.title, t.default_provider, t.branch, COALESCE(t.worktree, t.workspace_root) AS project,
       (SELECT json_extract(m.payload_json,'$.text') FROM orchestration_v2_projection_messages m
         WHERE m.thread_id = t.thread_id AND m.role = 'user' AND json_extract(m.payload_json,'$.createdBy') = 'user'
         ORDER BY m.created_at LIMIT 1) AS first_prompt,
       CASE
         WHEN COALESCE(req.pending_approvals,0) > 0                       THEN 'waiting:approval'
         WHEN COALESCE(req.pending_inputs,0)    > 0                       THEN 'waiting:input'
         WHEN lr.status IN ('preparing','queued','starting','running','waiting') THEN 'running'
         WHEN lr.status = 'failed' AND t.settled_override IS NULL AND t.settled_at IS NULL THEN 'failed'
         WHEN t.settled_override='settled' OR (t.settled_at IS NOT NULL AND t.settled_override IS NOT 'unsettled') THEN 'idle:settled'
         WHEN lr.completed_at IS NOT NULL AND lr.status NOT IN ('interrupted','cancelled')
              AND (t.last_visited IS NULL OR lr.completed_at > t.last_visited) THEN 'finished:unreviewed'
         ELSE 'idle'
       END AS state,
       MAX(t.updated_at, COALESCE(lr.completed_at,''), COALESCE(lr.requested_at,'')) AS last_activity
FROM t
LEFT JOIN latest_run lr ON lr.thread_id=t.thread_id AND lr.rn=1
LEFT JOIN req ON req.thread_id=t.thread_id
ORDER BY last_activity DESC

