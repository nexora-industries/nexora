-- Model calls are processed by the Worker, not lease-bound to a runner resource pool.
ALTER TABLE jobs ALTER COLUMN pool_id DROP NOT NULL;
