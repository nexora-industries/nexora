-- Remove the six optional view-extension bindings from stored template and
-- project snapshots. The feature and its dedicated endpoints were removed.
CREATE FUNCTION strip_view_extensions(def jsonb) RETURNS jsonb
LANGUAGE sql IMMUTABLE AS $$
  SELECT CASE
    WHEN jsonb_typeof(def->'views') = 'array' THEN
      jsonb_set(
        def,
        '{views}',
        COALESCE(
          (SELECT jsonb_agg(view - 'extensions') FROM jsonb_array_elements(def->'views') AS view),
          '[]'::jsonb
        )
      )
    ELSE def
  END
$$;

UPDATE templates
SET draft = strip_view_extensions(draft),
    published = strip_view_extensions(published)
WHERE draft ? 'views' OR published ? 'views';

UPDATE template_versions
SET snapshot = strip_view_extensions(snapshot)
WHERE snapshot ? 'views';

UPDATE projects
SET snapshot = strip_view_extensions(snapshot)
WHERE snapshot ? 'views';

DROP FUNCTION strip_view_extensions(jsonb);
