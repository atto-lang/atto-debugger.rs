CREATE TABLE builds (
  build TEXT PRIMARY KEY NOT NULL,
  artifact TEXT NOT NULL,
  static_manifest TEXT NOT NULL,
  probe_map TEXT NOT NULL
) STRICT;
CREATE TABLE streams (
  instance TEXT NOT NULL,
  boot TEXT NOT NULL,
  build TEXT NOT NULL REFERENCES builds(build),
  last_sequence BLOB NOT NULL CHECK(length(last_sequence)=8),
  PRIMARY KEY(instance,boot)
) STRICT;
CREATE TABLE events (
  instance TEXT NOT NULL,
  boot TEXT NOT NULL,
  sequence BLOB NOT NULL CHECK(length(sequence)=8),
  actor TEXT NOT NULL,
  incarnation BLOB NOT NULL CHECK(length(incarnation)=8),
  kind TEXT NOT NULL CHECK(kind IN ('spawn','send','receive','throw','raise','panic_notice','restart','stop','cancel','mailbox_pressure','scheduler_delay','catch','suspend','resume')),
  site BLOB CHECK(site IS NULL OR length(site)=8),
  PRIMARY KEY(instance,boot,sequence),
  FOREIGN KEY(instance,boot) REFERENCES streams(instance,boot)
) STRICT, WITHOUT ROWID;
CREATE INDEX events_actor ON events(instance,boot,actor,incarnation,sequence);
PRAGMA user_version=1;
