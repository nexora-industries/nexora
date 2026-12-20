-- Wiki 页面同步到知识中心时保留来源版本与知识库文档关联。
CREATE TABLE wiki_knowledge_links (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  page_id uuid NOT NULL,
  knowledge_base_id uuid NOT NULL,
  document_id uuid NOT NULL,
  source_version int NOT NULL CHECK(source_version > 0),
  source_commit_oid text,
  synced_by uuid NOT NULL,
  synced_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,page_id,knowledge_base_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,page_id) REFERENCES wiki_pages(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,knowledge_base_id) REFERENCES knowledge_bases(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(document_id) REFERENCES documents(id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,synced_by) REFERENCES memberships(tenant_id,id)
);

ALTER TABLE wiki_knowledge_links ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON wiki_knowledge_links
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON wiki_knowledge_links TO nexora_app;
