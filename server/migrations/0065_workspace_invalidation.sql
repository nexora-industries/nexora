-- A task's workspace snapshot is frozen when it starts. These invalidation
-- triggers make sure a later revocation, ownership change, disable, removal or
-- archive remains effective even if the access is restored before the task
-- resumes; an old task must not become valid again.
CREATE OR REPLACE FUNCTION workspace_invalidate_agent_access() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  UPDATE workspace_task_bindings
  SET invalidated_at=now(),invalidated_reason='agent access changed'
  WHERE agent_id=NEW.id AND invalidated_at IS NULL
    AND (NOT NEW.active OR NEW.owner_membership_id IS DISTINCT FROM OLD.owner_membership_id);
  RETURN NEW;
END $$;
CREATE TRIGGER workspace_invalidate_agent_access
  AFTER UPDATE OF active,owner_membership_id ON agents
  FOR EACH ROW EXECUTE FUNCTION workspace_invalidate_agent_access();

CREATE OR REPLACE FUNCTION workspace_invalidate_project_archive() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.archived AND NOT OLD.archived THEN
    UPDATE workspace_task_bindings
    SET invalidated_at=now(),invalidated_reason='project archived'
    WHERE project_id=NEW.id AND invalidated_at IS NULL;
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER workspace_invalidate_project_archive
  AFTER UPDATE OF archived ON projects
  FOR EACH ROW EXECUTE FUNCTION workspace_invalidate_project_archive();

CREATE OR REPLACE FUNCTION workspace_invalidate_project_agent() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF (TG_OP='DELETE' OR (NOT NEW.enabled AND OLD.enabled)) THEN
    UPDATE workspace_task_bindings
    SET invalidated_at=now(),invalidated_reason='agent disabled in project'
    WHERE project_id=CASE WHEN TG_OP='DELETE' THEN OLD.project_id ELSE NEW.project_id END
      AND agent_id=CASE WHEN TG_OP='DELETE' THEN OLD.agent_id ELSE NEW.agent_id END
      AND invalidated_at IS NULL;
  END IF;
  IF TG_OP='DELETE' THEN RETURN OLD; END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER workspace_invalidate_project_agent
  AFTER UPDATE OF enabled OR DELETE ON project_agents
  FOR EACH ROW EXECUTE FUNCTION workspace_invalidate_project_agent();

CREATE OR REPLACE FUNCTION workspace_invalidate_agent_grant() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  target_root uuid;
  target_agent uuid;
BEGIN
  target_root := CASE WHEN TG_OP='DELETE' THEN OLD.root_id ELSE NEW.root_id END;
  target_agent := CASE WHEN TG_OP='DELETE' THEN OLD.agent_id ELSE NEW.agent_id END;
  UPDATE workspace_task_bindings
  SET invalidated_at=now(),invalidated_reason='workspace grant changed'
  WHERE root_id=target_root AND agent_id=target_agent AND invalidated_at IS NULL;
  RETURN NULL;
END $$;
CREATE TRIGGER workspace_invalidate_agent_grant
  AFTER INSERT OR UPDATE OR DELETE ON workspace_agent_grants
  FOR EACH ROW EXECUTE FUNCTION workspace_invalidate_agent_grant();

CREATE OR REPLACE FUNCTION workspace_invalidate_project_member() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  UPDATE workspace_task_bindings b
  SET invalidated_at=now(),invalidated_reason='member project access changed'
  WHERE b.project_id=OLD.project_id AND b.invalidated_at IS NULL
    AND (b.owner_membership_id=OLD.membership_id
      OR EXISTS(SELECT 1 FROM tasks t JOIN flow_instances i ON i.id=t.instance_id
                WHERE t.id=b.task_id AND i.started_by=OLD.membership_id));
  IF TG_OP='DELETE' THEN RETURN OLD; END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER workspace_invalidate_project_member
  AFTER UPDATE OF role OR DELETE ON project_members
  FOR EACH ROW EXECUTE FUNCTION workspace_invalidate_project_member();

CREATE OR REPLACE FUNCTION workspace_invalidate_member_access() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF OLD.active AND NOT NEW.active THEN
    UPDATE workspace_task_bindings b
    SET invalidated_at=now(),invalidated_reason='member disabled'
    WHERE b.invalidated_at IS NULL
      AND (b.owner_membership_id=NEW.id
        OR EXISTS(SELECT 1 FROM tasks t JOIN flow_instances i ON i.id=t.instance_id
                  WHERE t.id=b.task_id AND i.started_by=NEW.id));
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER workspace_invalidate_member_access
  AFTER UPDATE OF active ON memberships
  FOR EACH ROW EXECUTE FUNCTION workspace_invalidate_member_access();
