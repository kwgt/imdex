CREATE TABLE catalog(
    id INTEGER PRIMARY KEY CHECK(id = 1),
    path_format TEXT NOT NULL,
    schema_version INTEGER NOT NULL CHECK(schema_version > 0)
);
CREATE TABLE file_state(
    file_id INTEGER PRIMARY KEY AUTOINCREMENT,
    relative_path BLOB NOT NULL CHECK(typeof(relative_path) = 'blob'),
    generation INTEGER NOT NULL CHECK(generation >= 1),
    present INTEGER NOT NULL CHECK(present IN (0, 1)),
    size_bytes INTEGER,
    modified_sec INTEGER,
    modified_nsec INTEGER,
    processed_generation INTEGER CHECK(processed_generation BETWEEN 1 AND generation)
);
CREATE UNIQUE INDEX file_state_live_path ON file_state(relative_path) WHERE present = 1;
CREATE TABLE update_skip(
    file_id INTEGER NOT NULL REFERENCES file_state(file_id) ON DELETE CASCADE,
    generation INTEGER NOT NULL CHECK(generation >= 1),
    reason TEXT CHECK(reason IS NULL OR length(trim(reason)) > 0),
    PRIMARY KEY(file_id, generation)
);
CREATE TABLE image_metadata(
    file_id INTEGER PRIMARY KEY REFERENCES file_state(file_id),
    source_generation INTEGER NOT NULL CHECK(source_generation >= 1),
    captured_local TEXT,
    offset_minutes INTEGER,
    latitude REAL CHECK(latitude BETWEEN -90.0 AND 90.0),
    longitude REAL CHECK(longitude BETWEEN -180.0 AND 180.0),
    place_name TEXT,
    place_status TEXT NOT NULL CHECK(place_status IN ('no_gps', 'obtained', 'not_found', 'retry')),
    summary TEXT,
    summary_language TEXT,
    objects_json TEXT,
    CHECK((latitude IS NULL) = (longitude IS NULL))
);
CREATE INDEX image_metadata_date ON image_metadata(captured_local);
CREATE TABLE image_tags(
    file_id INTEGER REFERENCES image_metadata(file_id) NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('subject', 'scene')),
    tag TEXT NOT NULL CHECK(length(tag) > 0),
    PRIMARY KEY(file_id, kind, tag)
);
CREATE INDEX image_tags_lookup ON image_tags(tag, file_id);
CREATE TABLE embedding_profile(
    kind TEXT PRIMARY KEY CHECK(kind IN ('summary', 'image')),
    model_id TEXT NOT NULL,
    model_revision TEXT NOT NULL,
    dimension INTEGER NOT NULL CHECK(dimension > 0),
    metric TEXT NOT NULL
);
CREATE VIRTUAL TABLE summary_fts USING fts5(summary, tokenize='trigram case_sensitive 1');
CREATE VIRTUAL TABLE summary_vec USING vec0(embedding float[384] distance_metric=cosine);
CREATE VIRTUAL TABLE image_vec USING vec0(embedding float[512] distance_metric=cosine);
