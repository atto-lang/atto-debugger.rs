CREATE TABLE retention_ledger (
  instance TEXT NOT NULL,
  boot TEXT NOT NULL,
  baseline INTEGER NOT NULL CHECK(baseline>=0),
  added INTEGER NOT NULL CHECK(added>=0),
  removed INTEGER NOT NULL CHECK(removed>=0),
  CHECK(baseline<=9223372036854775807-added),
  CHECK(removed<=baseline+added),
  PRIMARY KEY(instance,boot),
  FOREIGN KEY(instance,boot) REFERENCES streams(instance,boot)
) STRICT, WITHOUT ROWID;
INSERT INTO retention_ledger SELECT s.instance,s.boot,
  (SELECT count(*) FROM events e WHERE e.instance=s.instance AND e.boot=s.boot),0,0
  FROM streams s;
CREATE TRIGGER ledger_new_stream AFTER INSERT ON streams BEGIN
  INSERT INTO retention_ledger VALUES (NEW.instance,NEW.boot,0,0,0);
END;
CREATE TRIGGER ledger_insert_event AFTER INSERT ON events BEGIN
  UPDATE retention_ledger SET added=added+1
    WHERE instance=NEW.instance AND boot=NEW.boot AND added<9223372036854775807-baseline;
  SELECT CASE WHEN changes()!=1 THEN RAISE(ABORT,'retention ledger insert rejected') END;
END;
CREATE TRIGGER ledger_delete_event AFTER DELETE ON events BEGIN
  UPDATE retention_ledger SET removed=removed+1
    WHERE instance=OLD.instance AND boot=OLD.boot AND removed<baseline+added;
  SELECT CASE WHEN changes()!=1 THEN RAISE(ABORT,'retention ledger delete rejected') END;
END;
PRAGMA user_version=2;
