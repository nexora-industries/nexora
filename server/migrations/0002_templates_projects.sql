-- Templates, project snapshots, generic views and records.
ALTER TABLE tenants ADD COLUMN templates_seeded boolean NOT NULL DEFAULT false;

CREATE TABLE templates (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  draft jsonb NOT NULL,
  version int NOT NULL DEFAULT 1,
  publish_enabled boolean NOT NULL DEFAULT false,
  published_version int,
  published jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,name)
);
CREATE TABLE template_versions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  template_id uuid NOT NULL,
  version int NOT NULL,
  snapshot jsonb NOT NULL,
  published_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(template_id,version),
  FOREIGN KEY(tenant_id,template_id) REFERENCES templates(tenant_id,id) ON DELETE CASCADE
);
CREATE TABLE projects (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  template_id uuid REFERENCES templates(id) ON DELETE SET NULL,
  template_name text NOT NULL,
  template_version int NOT NULL,
  snapshot jsonb NOT NULL,
  archived boolean NOT NULL DEFAULT false,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE TABLE project_members (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  role text NOT NULL CHECK(role IN ('owner','editor','viewer','guest')),
  PRIMARY KEY(tenant_id,project_id,membership_id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE TABLE view_preferences (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  view_key text NOT NULL,
  columns text[] NOT NULL,
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,project_id,membership_id,view_key),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id)
);
CREATE TABLE records (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  view_key text NOT NULL,
  title text NOT NULL DEFAULT '',
  body text NOT NULL DEFAULT '',
  data jsonb NOT NULL DEFAULT '{}',
  parent_id uuid,
  status text NOT NULL DEFAULT 'draft',
  revision int NOT NULL DEFAULT 1,
  created_by uuid NOT NULL,
  updated_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  UNIQUE(tenant_id,project_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,updated_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX records_list ON records(tenant_id,project_id,view_key,updated_at DESC,id DESC)
  WHERE deleted_at IS NULL;
CREATE TABLE record_revisions (
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  revision int NOT NULL,
  view_key text NOT NULL,
  title text NOT NULL,
  body text NOT NULL,
  data jsonb NOT NULL,
  parent_id uuid,
  status text NOT NULL,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  PRIMARY KEY(tenant_id,project_id,record_id,revision),
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE
);
CREATE TABLE record_links (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  from_record_id uuid NOT NULL,
  to_record_id uuid NOT NULL,
  kind text NOT NULL DEFAULT 'related',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,project_id,from_record_id,to_record_id,kind),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,from_record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,to_record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE
);
CREATE TABLE comments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  author_id uuid NOT NULL,
  body text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,author_id) REFERENCES memberships(tenant_id,id)
);
CREATE TABLE attachments (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  name text NOT NULL,
  content_type text NOT NULL,
  size int NOT NULL,
  content bytea NOT NULL,
  uploaded_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,uploaded_by) REFERENCES memberships(tenant_id,id)
);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['templates','template_versions','projects','project_members','view_preferences',
    'records','record_revisions','record_links','comments','attachments'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON templates,template_versions,projects,project_members,view_preferences,
  records,record_revisions,record_links,comments,attachments TO nexora_app;
GRANT UPDATE(templates_seeded) ON tenants TO nexora_app;
