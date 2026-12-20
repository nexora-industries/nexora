-- 合并请求条件自动合并与队列执行状态。

ALTER TABLE pull_requests ADD COLUMN auto_merge boolean NOT NULL DEFAULT false;
ALTER TABLE pull_requests ADD COLUMN auto_merge_method text;
ALTER TABLE pull_requests ADD COLUMN auto_merge_delete_source boolean NOT NULL DEFAULT false;
ALTER TABLE pull_requests ADD COLUMN auto_merge_message text NOT NULL DEFAULT '';
ALTER TABLE pull_requests ADD COLUMN auto_merge_requested_by uuid;
ALTER TABLE pull_requests ADD COLUMN auto_merge_requested_at timestamptz;
ALTER TABLE pull_requests ADD COLUMN auto_merge_error text NOT NULL DEFAULT '';

CREATE INDEX pull_requests_auto_merge
  ON pull_requests(tenant_id,auto_merge,state,created_at)
  WHERE auto_merge AND state='open';
