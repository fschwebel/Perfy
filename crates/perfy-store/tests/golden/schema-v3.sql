-- table entity
CREATE TABLE entity (
    id INTEGER PRIMARY KEY,
    stable_key TEXT NOT NULL UNIQUE,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
) STRICT;
-- table episode
CREATE TABLE episode (
    id INTEGER PRIMARY KEY,
    resource INTEGER NOT NULL CHECK (resource BETWEEN 0 AND 255),
    entity TEXT NOT NULL,
    start_ts INTEGER NOT NULL,
    end_ts INTEGER NOT NULL CHECK (end_ts > start_ts),
    sustained INTEGER NOT NULL CHECK (sustained IN (0, 1)),
    tags INTEGER NOT NULL CHECK (tags >= 0),
    confidence REAL NOT NULL CHECK (confidence BETWEEN 0 AND 1),
    workload INTEGER CHECK (workload BETWEEN 0 AND 255),
    version INTEGER NOT NULL CHECK (version >= 0),
    top BLOB NOT NULL
) STRICT;
-- index episode_end
CREATE INDEX episode_end ON episode (end_ts);
-- table event
CREATE TABLE event (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    kind INTEGER NOT NULL,
    entity INTEGER REFERENCES entity (id),
    data BLOB
) STRICT;
-- index event_ts
CREATE INDEX event_ts ON event (ts);
-- table inventory_snapshot
CREATE TABLE inventory_snapshot (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    data BLOB NOT NULL
) STRICT;
-- table job_state
CREATE TABLE job_state (
    name TEXT PRIMARY KEY,
    done_until INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
-- table label_rollup
CREATE TABLE label_rollup (
    id INTEGER PRIMARY KEY,
    level INTEGER NOT NULL CHECK (level IN (60, 3600)),
    day INTEGER NOT NULL,
    data BLOB NOT NULL,
    UNIQUE (level, day)
) STRICT;
-- table metric
CREATE TABLE metric (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    unit INTEGER NOT NULL REFERENCES unit (id),
    kind INTEGER NOT NULL CHECK (kind IN (1, 2, 3)),
    hot_threshold REAL,
    histogram_edges BLOB
) STRICT;
-- table proc_block
CREATE TABLE proc_block (
    id INTEGER PRIMARY KEY,
    sample_group INTEGER NOT NULL REFERENCES sample_group (id),
    block_start INTEGER NOT NULL,
    tick_count INTEGER NOT NULL CHECK (tick_count >= 0),
    row_count INTEGER NOT NULL CHECK (row_count >= 0),
    data BLOB NOT NULL,
    UNIQUE (sample_group, block_start)
) STRICT;
-- table proc_day
CREATE TABLE proc_day (
    day INTEGER NOT NULL,
    image INTEGER NOT NULL REFERENCES proc_image (id),
    instances INTEGER NOT NULL CHECK (instances > 0),
    rows INTEGER NOT NULL CHECK (rows > 0),
    cpu_time INTEGER NOT NULL CHECK (cpu_time >= 0),
    cpu_time_max INTEGER NOT NULL CHECK (cpu_time_max >= 0),
    private_max INTEGER NOT NULL CHECK (private_max >= 0),
    working_set_max INTEGER NOT NULL CHECK (working_set_max >= 0),
    io_bytes INTEGER NOT NULL CHECK (io_bytes >= 0),
    PRIMARY KEY (day, image)
) STRICT, WITHOUT ROWID;
-- table proc_image
CREATE TABLE proc_image (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
) STRICT;
-- table proc_instance
CREATE TABLE proc_instance (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    pid INTEGER NOT NULL CHECK (pid >= 0),
    create_time INTEGER NOT NULL,
    image INTEGER NOT NULL REFERENCES proc_image (id),
    parent_pid INTEGER NOT NULL CHECK (parent_pid >= 0),
    parent INTEGER REFERENCES proc_instance (id) ON DELETE SET NULL,
    first_ts INTEGER NOT NULL,
    last_ts INTEGER NOT NULL CHECK (last_ts >= first_ts),
    UNIQUE (pid, create_time)
) STRICT;
-- index proc_instance_image
CREATE INDEX proc_instance_image ON proc_instance (image);
-- index proc_instance_parent
CREATE INDEX proc_instance_parent ON proc_instance (parent);
-- index proc_instance_parent_pid
CREATE INDEX proc_instance_parent_pid ON proc_instance (parent_pid);
-- table quarantine
CREATE TABLE quarantine (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    origin TEXT NOT NULL CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block')),
    origin_id INTEGER NOT NULL,
    reason TEXT NOT NULL,
    data BLOB NOT NULL
, sample_group INTEGER, series INTEGER, block_end INTEGER) STRICT;
-- table raw_chunk
CREATE TABLE raw_chunk (
    id INTEGER PRIMARY KEY,
    series INTEGER NOT NULL REFERENCES series (id),
    block_start INTEGER NOT NULL,
    valid_count INTEGER NOT NULL CHECK (valid_count >= 0),
    min_value INTEGER,
    max_value INTEGER,
    data BLOB NOT NULL,
    UNIQUE (series, block_start)
) STRICT;
-- table raw_ticks
CREATE TABLE raw_ticks (
    id INTEGER PRIMARY KEY,
    sample_group INTEGER NOT NULL REFERENCES sample_group (id),
    block_start INTEGER NOT NULL,
    tick_count INTEGER NOT NULL CHECK (tick_count >= 0),
    data BLOB NOT NULL,
    UNIQUE (sample_group, block_start)
) STRICT;
-- table rollup
CREATE TABLE rollup (
    id INTEGER PRIMARY KEY,
    level INTEGER NOT NULL CHECK (level IN (60, 3600)),
    series INTEGER NOT NULL REFERENCES series (id),
    day INTEGER NOT NULL,
    data BLOB NOT NULL,
    UNIQUE (level, series, day)
) STRICT;
-- table sample_group
CREATE TABLE sample_group (
    id INTEGER PRIMARY KEY CHECK (id BETWEEN 0 AND 65535),
    name TEXT NOT NULL UNIQUE,
    period_us INTEGER NOT NULL CHECK (period_us > 0)
) STRICT;
-- table series
CREATE TABLE series (
    id INTEGER PRIMARY KEY CHECK (id BETWEEN 0 AND 4294967295),
    metric INTEGER NOT NULL REFERENCES metric (id),
    entity INTEGER NOT NULL REFERENCES entity (id),
    source TEXT NOT NULL,
    sample_group INTEGER NOT NULL REFERENCES sample_group (id),
    scale REAL NOT NULL CHECK (scale > 0),
    counter_bits INTEGER CHECK (counter_bits BETWEEN 1 AND 64),
    first_ts INTEGER,
    last_ts INTEGER,
    UNIQUE (metric, entity, source)
) STRICT;
-- table session
CREATE TABLE session (
    id INTEGER PRIMARY KEY,
    boot INTEGER NOT NULL,
    start_ts INTEGER NOT NULL,
    end_ts INTEGER,
    clean_shutdown INTEGER NOT NULL DEFAULT 0 CHECK (clean_shutdown IN (0, 1))
) STRICT;
-- table stage
CREATE TABLE stage (
    id INTEGER PRIMARY KEY,
    t0 INTEGER NOT NULL,
    t1 INTEGER NOT NULL CHECK (t1 >= t0),
    data BLOB NOT NULL
) STRICT;
-- table system_event
CREATE TABLE system_event (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    kind INTEGER NOT NULL CHECK (kind BETWEEN 1 AND 255),
    record INTEGER NOT NULL CHECK (record >= 0),
    UNIQUE (ts, kind, record)
) STRICT;
-- table unit
CREATE TABLE unit (
    id INTEGER PRIMARY KEY,
    symbol TEXT NOT NULL UNIQUE
) STRICT;
-- table workload_session
CREATE TABLE workload_session (
    id INTEGER PRIMARY KEY,
    workload INTEGER NOT NULL CHECK (workload BETWEEN 1 AND 255),
    start_ts INTEGER NOT NULL,
    end_ts INTEGER NOT NULL CHECK (end_ts > start_ts),
    seconds INTEGER NOT NULL CHECK (seconds > 0),
    version INTEGER NOT NULL CHECK (version >= 0),
    summary BLOB NOT NULL
) STRICT;
-- index workload_session_end
CREATE INDEX workload_session_end ON workload_session (end_ts);
