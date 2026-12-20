-- 仓库讨论与 Wiki 页面/历史版本。

CREATE TABLE discussion_topics (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  number int NOT NULL CHECK(number > 0),
  title text NOT NULL,
  body text NOT NULL DEFAULT '',
  category text NOT NULL DEFAULT 'general',
  pinned boolean NOT NULL DEFAULT false,
  accepted_post_id uuid,
  accepted_by uuid,
  accepted_at timestamptz,
  issue_id uuid,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,number),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,accepted_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,issue_id) REFERENCES issues(tenant_id,id) ON DELETE SET NULL
);
CREATE INDEX discussion_topics_repo ON discussion_topics(tenant_id,repository_id,pinned DESC,created_at DESC);

CREATE TABLE discussion_posts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  topic_id uuid NOT NULL,
  author_membership_id uuid NOT NULL,
  body text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,topic_id) REFERENCES discussion_topics(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,author_membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX discussion_posts_topic ON discussion_posts(tenant_id,topic_id,created_at);

ALTER TABLE discussion_topics
  ADD CONSTRAINT discussion_accepted_post_fk
    FOREIGN KEY(tenant_id,accepted_post_id) REFERENCES discussion_posts(tenant_id,id)
    ON DELETE SET NULL (accepted_post_id);

CREATE TABLE wiki_pages (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  slug text NOT NULL,
  title text NOT NULL,
  body text NOT NULL,
  version int NOT NULL CHECK(version > 0),
  source_commit_oid text,
  created_by uuid NOT NULL,
  updated_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,slug),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,updated_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE wiki_revisions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  page_id uuid NOT NULL,
  version int NOT NULL CHECK(version > 0),
  title text NOT NULL,
  body text NOT NULL,
  source_commit_oid text,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,page_id,version),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,page_id) REFERENCES wiki_pages(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['discussion_topics','discussion_posts','wiki_pages','wiki_revisions'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON discussion_topics,discussion_posts,wiki_pages,wiki_revisions
  TO nexora_app;
