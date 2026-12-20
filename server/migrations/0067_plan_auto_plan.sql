-- Per-project automatic planning rules for selected record views. Each rule
-- selects a local flow range and when the start date is anchored (creation day
-- or the next working day); new records in the view receive a draft plan.
ALTER TABLE project_plans ADD COLUMN auto_plan jsonb NOT NULL DEFAULT '[]'::jsonb;
