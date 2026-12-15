-- Mounted only by the loopback development Compose service.
CREATE ROLE nexora_app NOLOGIN NOSUPERUSER NOBYPASSRLS;
CREATE ROLE nexora_dev_app LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS PASSWORD 'nexora-local-app';
GRANT nexora_app TO nexora_dev_app;
