-- Model catalog, agent definitions, test runs, usage and knowledge storage.
CREATE TABLE providers (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  name text NOT NULL,
  kind text NOT NULL DEFAULT 'mock' CHECK(kind IN ('mock','openai','azure','custom')),
  base_url text NOT NULL DEFAULT '',
  credential_ref text NOT NULL DEFAULT '',
  active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,name),
  UNIQUE(tenant_id,id)
);
CREATE TABLE models (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  provider_id uuid NOT NULL,
  name text NOT NULL,
  identifier text NOT NULL,
  capabilities jsonb NOT NULL DEFAULT '[]',
  active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,provider_id,identifier),
  FOREIGN KEY(tenant_id,provider_id) REFERENCES providers(tenant_id,id) ON DELETE CASCADE
);
CREATE TABLE model_prices (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  model_id uuid NOT NULL,
  unit text NOT NULL DEFAULT '千 tokens',
  input_price numeric(18,6) NOT NULL DEFAULT 0 CHECK(input_price >= 0),
  output_price numeric(18,6) NOT NULL DEFAULT 0 CHECK(output_price >= 0),
  currency text NOT NULL DEFAULT 'CNY',
  effective_from timestamptz NOT NULL DEFAULT now(),
  created_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,model_id) REFERENCES models(tenant_id,id) ON DELETE CASCADE
);
CREATE TABLE agents (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  draft jsonb NOT NULL,
  version int NOT NULL DEFAULT 1,
  active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,name),
  UNIQUE(tenant_id,id)
);
CREATE TABLE agent_versions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  agent_id uuid NOT NULL,
  version int NOT NULL,
  snapshot jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,agent_id,version),
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE
);
CREATE TABLE agent_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid,
  agent_id uuid NOT NULL,
  agent_version int NOT NULL,
  task_id uuid,
  status text NOT NULL DEFAULT 'completed' CHECK(status IN ('pending','completed','failed')),
  input jsonb NOT NULL DEFAULT '{}',
  output jsonb NOT NULL DEFAULT '{}',
  model_id uuid,
  created_by uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,agent_id) REFERENCES agents(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE SET NULL,
  FOREIGN KEY(task_id) REFERENCES tasks(id) ON DELETE SET NULL
);
CREATE TABLE usage_entries (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid,
  agent_run_id uuid NOT NULL,
  model_id uuid,
  input_tokens int NOT NULL DEFAULT 0,
  output_tokens int NOT NULL DEFAULT 0,
  cost numeric(18,6) NOT NULL DEFAULT 0,
  currency text NOT NULL DEFAULT 'CNY',
  receipt_key text,
  created_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(agent_run_id) REFERENCES agent_runs(id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX usage_receipt ON usage_entries(tenant_id,agent_run_id,receipt_key)
  WHERE receipt_key IS NOT NULL;

CREATE TABLE knowledge_bases (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  project_id uuid,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id)
);
CREATE TABLE documents (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  knowledge_base_id uuid NOT NULL,
  name text NOT NULL,
  content_type text NOT NULL DEFAULT 'text/plain',
  content text NOT NULL,
  version int NOT NULL DEFAULT 1,
  status text NOT NULL DEFAULT 'indexed' CHECK(status IN ('pending','indexed','failed')),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,knowledge_base_id) REFERENCES knowledge_bases(tenant_id,id) ON DELETE CASCADE
);
CREATE TABLE document_versions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  document_id uuid NOT NULL,
  version int NOT NULL,
  content text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,document_id,version),
  FOREIGN KEY(document_id) REFERENCES documents(id) ON DELETE CASCADE
);
CREATE TABLE chunks (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  document_id uuid NOT NULL,
  document_version int NOT NULL,
  position int NOT NULL,
  content text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,document_id,document_version,position),
  FOREIGN KEY(document_id) REFERENCES documents(id) ON DELETE CASCADE
);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['providers','models','model_prices','agents','agent_versions','agent_runs',
    'usage_entries','knowledge_bases','documents','document_versions','chunks'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON providers,models,model_prices,agents,agent_versions,agent_runs,
  usage_entries,knowledge_bases,documents,document_versions,chunks TO nexora_app;
