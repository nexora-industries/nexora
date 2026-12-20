-- 讨论主题同步到知识中心时保留来源回复数和更新时间。
CREATE TABLE discussion_knowledge_links (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  topic_id uuid NOT NULL,
  knowledge_base_id uuid NOT NULL,
  document_id uuid NOT NULL,
  source_post_count int NOT NULL DEFAULT 0,
  source_updated_at timestamptz NOT NULL,
  synced_by uuid NOT NULL,
  synced_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,topic_id,knowledge_base_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,topic_id) REFERENCES discussion_topics(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,knowledge_base_id) REFERENCES knowledge_bases(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(document_id) REFERENCES documents(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,synced_by) REFERENCES memberships(tenant_id,id)
);

ALTER TABLE discussion_knowledge_links ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON discussion_knowledge_links
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON discussion_knowledge_links TO nexora_app;
