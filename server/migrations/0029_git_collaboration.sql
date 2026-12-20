-- 议题、合并请求、评审轮次、行级批注、检查结果与请求幂等记录。

CREATE TABLE milestones (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  title text NOT NULL,
  description text NOT NULL DEFAULT '',
  due_on date,
  state text NOT NULL DEFAULT 'open' CHECK(state IN ('open','closed')),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,title),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE issues (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  number int NOT NULL CHECK(number > 0),
  title text NOT NULL,
  body text NOT NULL DEFAULT '',
  kind text NOT NULL DEFAULT 'task' CHECK(kind IN ('bug','suggestion','task','other')),
  state text NOT NULL DEFAULT 'open' CHECK(state IN ('open','closed')),
  author_membership_id uuid NOT NULL,
  assignee_membership_id uuid,
  milestone_id uuid,
  labels text[] NOT NULL DEFAULT '{}',
  parent_issue_id uuid,
  source_path text NOT NULL DEFAULT '',
  source_line int CHECK(source_line IS NULL OR source_line > 0),
  source_oid text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  closed_at timestamptz,
  closed_by uuid,
  UNIQUE(tenant_id,repository_id,number),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,author_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,assignee_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,milestone_id) REFERENCES milestones(tenant_id,id),
  FOREIGN KEY(tenant_id,parent_issue_id) REFERENCES issues(tenant_id,id),
  FOREIGN KEY(tenant_id,closed_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX issues_repo_state ON issues(tenant_id,repository_id,state,number);
CREATE INDEX issues_assignee ON issues(tenant_id,repository_id,assignee_membership_id);

CREATE TABLE issue_comments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  issue_id uuid NOT NULL,
  author_membership_id uuid NOT NULL,
  body text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,issue_id) REFERENCES issues(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,author_membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX issue_comments_issue ON issue_comments(tenant_id,issue_id,created_at);

CREATE TABLE issue_dependencies (
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  issue_id uuid NOT NULL,
  blocked_by_issue_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,issue_id,blocked_by_issue_id),
  CHECK(issue_id <> blocked_by_issue_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,issue_id) REFERENCES issues(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,blocked_by_issue_id) REFERENCES issues(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE pull_requests (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  number int NOT NULL CHECK(number > 0),
  title text NOT NULL,
  body text NOT NULL DEFAULT '',
  author_membership_id uuid NOT NULL,
  source_repository_id uuid NOT NULL,
  source_branch text NOT NULL,
  target_branch text NOT NULL,
  state text NOT NULL DEFAULT 'open' CHECK(state IN ('open','closed','merged')),
  draft boolean NOT NULL DEFAULT false,
  base_oid text NOT NULL,
  head_oid text NOT NULL,
  merge_base_oid text,
  merged_oid text,
  merge_method text,
  merged_by uuid,
  merged_at timestamptz,
  closed_at timestamptz,
  closed_by uuid,
  labels text[] NOT NULL DEFAULT '{}',
  files_changed int NOT NULL DEFAULT 0,
  additions int NOT NULL DEFAULT 0,
  deletions int NOT NULL DEFAULT 0,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,number),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,source_repository_id) REFERENCES repositories(tenant_id,id),
  FOREIGN KEY(tenant_id,author_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,merged_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,closed_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX pull_requests_repo_state ON pull_requests(tenant_id,repository_id,state,number);
CREATE INDEX pull_requests_source ON pull_requests(tenant_id,repository_id,source_branch) WHERE state='open';
CREATE INDEX pull_requests_target ON pull_requests(tenant_id,repository_id,target_branch) WHERE state='open';

CREATE TABLE pull_request_reviewers (
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pull_request_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  requested_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,pull_request_id,membership_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,pull_request_id) REFERENCES pull_requests(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,requested_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE review_rounds (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pull_request_id uuid NOT NULL,
  round int NOT NULL CHECK(round > 0),
  head_oid text NOT NULL,
  base_oid text NOT NULL,
  merge_base_oid text,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,pull_request_id,round),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,pull_request_id) REFERENCES pull_requests(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE pull_request_reviews (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pull_request_id uuid NOT NULL,
  round_id uuid NOT NULL,
  reviewer_membership_id uuid NOT NULL,
  verdict text NOT NULL CHECK(verdict IN ('approve','request_changes','comment')),
  body text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,pull_request_id) REFERENCES pull_requests(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,round_id) REFERENCES review_rounds(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,reviewer_membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX pull_request_reviews_pr ON pull_request_reviews(tenant_id,pull_request_id,round_id,created_at);

CREATE TABLE review_comments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pull_request_id uuid NOT NULL,
  round_id uuid NOT NULL,
  review_id uuid,
  author_membership_id uuid NOT NULL,
  path text NOT NULL,
  side text NOT NULL DEFAULT 'new' CHECK(side IN ('old','new')),
  start_line int NOT NULL CHECK(start_line > 0),
  end_line int NOT NULL,
  body text NOT NULL,
  blocking boolean NOT NULL DEFAULT false,
  resolved_at timestamptz,
  resolved_by uuid,
  resolution_note text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  CHECK(end_line >= start_line),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,pull_request_id) REFERENCES pull_requests(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,round_id) REFERENCES review_rounds(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,review_id) REFERENCES pull_request_reviews(tenant_id,id),
  FOREIGN KEY(tenant_id,author_membership_id) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,resolved_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX review_comments_pr ON review_comments(tenant_id,pull_request_id,created_at);

CREATE TABLE pull_request_issues (
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  pull_request_id uuid NOT NULL,
  issue_id uuid NOT NULL,
  closing boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,pull_request_id,issue_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,pull_request_id) REFERENCES pull_requests(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,issue_id) REFERENCES issues(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE check_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  name text NOT NULL,
  head_oid text NOT NULL,
  status text NOT NULL CHECK(status IN ('queued','in_progress','completed')),
  conclusion text CHECK(conclusion IS NULL OR conclusion IN
    ('success','failure','neutral','cancelled','skipped','timed_out')),
  source text NOT NULL DEFAULT 'api',
  details_url text NOT NULL DEFAULT '',
  attempt int NOT NULL DEFAULT 1 CHECK(attempt > 0),
  created_by uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX check_runs_lookup ON check_runs(tenant_id,repository_id,head_oid,name,created_at DESC);

CREATE TABLE repository_idempotency (
  tenant_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  scope text NOT NULL,
  key text NOT NULL,
  request_hash text NOT NULL,
  response jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,membership_id,scope,key),
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['milestones','issues','issue_comments','issue_dependencies',
      'pull_requests','pull_request_reviewers','review_rounds','pull_request_reviews',
      'review_comments','pull_request_issues','check_runs','repository_idempotency'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON milestones,issues,issue_comments,issue_dependencies,
  pull_requests,pull_request_reviewers,review_rounds,pull_request_reviews,review_comments,
  pull_request_issues,check_runs,repository_idempotency TO nexora_app;
