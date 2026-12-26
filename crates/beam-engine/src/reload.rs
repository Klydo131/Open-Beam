//! Keeping up with files that change while the server runs.
//!
//! File datasets are served from a column-store copy, so a changed file is
//! not seen until its copy is made again. [`Engine::reload_changed`] does
//! that: once a file has stopped changing, its new copy is built beside the
//! old one, and every dataset that depends on it moves over in one step. A
//! file that cannot take over (gone, half-written, or with other columns)
//! changes nothing: the last good copy stays, and [`Engine::freshness`] says
//! how old it is and why.

use super::*;
use std::time::{Duration, Instant, SystemTime};

/// What a file looked like: its size and when it was last changed.
type Stamp = (u64, SystemTime);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// A configured file, and the version of it being served.
#[derive(Debug, Clone)]
pub(crate) struct FileOrigin {
    spec: DatasetSpec,
    /// The file itself, with links followed: the only path the sealed
    /// database may read.
    real: PathBuf,
    format: Format,
    /// The columns as the file declared them, so that a new version is read
    /// the same way rather than guessed afresh.
    columns: Vec<(String, String)>,
    served: Stamp,
    /// What the file looked like at the last look, `None` if it was gone.
    seen: Option<Stamp>,
    /// A version that was refused, and why; not tried again until it changes.
    refused: Option<(Option<Stamp>, String)>,
}

/// Where a dataset's rows come from. Uploads have none: their files are the
/// server's own and never change.
#[derive(Debug, Clone)]
pub(crate) enum Origin {
    File(Box<FileOrigin>),
    /// Worked out from other datasets by a query.
    Made(Vec<String>),
    /// Made with [`Engine::add_lookup`]: the two datasets, and the query.
    Joined([String; 2], String),
}

impl Origin {
    pub(crate) fn file(conn: &Connection, spec: &DatasetSpec, real: &Path, served: Option<Stamp>) -> Option<Self> {
        let Source::File { format, .. } = &spec.source else {
            return None;
        };
        let format = format.or_else(|| infer_format(real))?;
        let served = served?;
        Some(Origin::File(Box::new(FileOrigin {
            columns: declared(conn, &reader(real, format)?).ok()?,
            spec: spec.clone(),
            real: real.to_path_buf(),
            format,
            served,
            seen: Some(served),
            refused: None,
        })))
    }

    fn sources(&self) -> &[String] {
        match self {
            Origin::File(_) => &[],
            Origin::Made(from) => from,
            Origin::Joined(from, _) => from,
        }
    }
}

pub(crate) fn stamp_of(spec: &DatasetSpec) -> Option<Stamp> {
    spec_path(spec).and_then(stamp)
}

fn reader(path: &Path, format: Format) -> Option<String> {
    let path = quote_literal(path.to_str()?);
    Some(match format {
        Format::Csv => format!("read_csv({path})"),
        Format::Parquet => format!("read_parquet({path})"),
    })
}

/// How old a dataset's data is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Freshness {
    /// When the file behind it was last changed, as served; the oldest, if
    /// it is worked out from several.
    pub changed: SystemTime,
    /// Why a newer version of a file is not being served, as a sentence.
    pub problem: Option<String>,
}

/// One file that was looked at because it had changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reloaded {
    pub dataset: String,
    /// `None` when the new version is now served.
    pub problem: Option<String>,
}

/// A name no dataset can have, for the new version while it is built.
const NEXT: &str = "beam next";

type Origins = std::collections::HashMap<String, Origin>;

/// The file datasets `name` is worked out from: itself, for a file.
fn files_behind<'a>(origins: &'a Origins, name: &str, found: &mut Vec<&'a str>, visited: &mut HashSet<String>) {
    if !visited.insert(name.to_string()) {
        return;
    }
    match origins.get_key_value(name) {
        Some((own, Origin::File(_))) => found.push(own),
        Some((_, made)) => made
            .sources()
            .iter()
            .for_each(|from| files_behind(origins, from, found, visited)),
        None => {}
    }
}

fn behind<'a>(origins: &'a Origins, name: &str) -> Vec<&'a str> {
    let mut found = Vec::new();
    files_behind(origins, name, &mut found, &mut HashSet::new());
    found
}

impl Engine {
    /// How old `name`'s data is; `None` for uploads and for queries whose
    /// files are not known.
    pub fn freshness(&self, name: &str) -> Option<Freshness> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let origins = self.origins.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Option<Freshness> = None;
        for file in behind(&origins, name) {
            let Some(Origin::File(origin)) = origins.get(file) else {
                continue;
            };
            // Without a copy, the file itself is read each time.
            let live = !cache.contains_key(file);
            let changed = if live { stamp(&origin.real)?.1 } else { origin.served.1 };
            let problem = origin.refused.as_ref().filter(|_| !live).map(|(_, why)| why.clone());
            out = Some(match out {
                None => Freshness { changed, problem },
                Some(so_far) => Freshness {
                    changed: so_far.changed.min(changed),
                    problem: so_far.problem.or(problem),
                },
            });
        }
        out
    }

    /// Identifies the data `name` holds now. It stays the same across a
    /// restart and changes when the data does, so an answer given in parts
    /// can tell that the parts would not belong together.
    pub fn version(&self, name: &str) -> String {
        use std::hash::{Hash, Hasher};
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let origins = self.origins.lock().unwrap_or_else(|e| e.into_inner());
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let mut files = behind(&origins, name);
        files.sort_unstable();
        for file in files {
            match (cache.get(file), origins.get(file)) {
                (Some(copy), _) => copy.file_name().hash(&mut hasher),
                (None, Some(Origin::File(origin))) => stamp(&origin.real).hash(&mut hasher),
                _ => {}
            }
        }
        cache.get(name).and_then(|copy| copy.file_name()).hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    /// Notes which datasets a query reads, found with the engine's own
    /// parser. A name that is not a dataset (a `WITH` name) does no harm.
    pub(crate) fn note_queries(&self, specs: &[DatasetSpec]) {
        fn names(tree: &Value, found: &mut HashSet<String>) {
            match tree {
                Value::Object(map) => {
                    if let Some(name) = map.get("table_name").and_then(Value::as_str) {
                        found.insert(name.to_ascii_lowercase());
                    }
                    map.values().for_each(|v| names(v, found));
                }
                Value::Array(items) => items.iter().for_each(|v| names(v, found)),
                _ => {}
            }
        }
        for spec in specs {
            let Source::Query(sql) = &spec.source else { continue };
            let Ok(tree) = self.parse_select(sql.trim().trim_end_matches(';')) else {
                continue;
            };
            let mut found = HashSet::new();
            names(&tree, &mut found);
            let from = self
                .datasets()
                .into_iter()
                .map(|d| d.name)
                .filter(|d| *d != spec.name && found.contains(&d.to_ascii_lowercase()))
                .collect();
            self.origins
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(spec.name.clone(), Origin::Made(from));
        }
    }

    /// Looks at every configured file and serves the new version of each one
    /// that has changed and then stayed the same since the last call. Call
    /// it regularly; when nothing changed it only asks for each file's size
    /// and time. Returns the files that took over or were newly refused.
    pub fn reload_changed(&self) -> Vec<Reloaded> {
        let Some(dir) = self.upload_dir.as_deref() else {
            return Vec::new(); // every file is read afresh each time
        };
        self.delete_retired();
        let watched: Vec<(String, FileOrigin)> = {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let origins = self.origins.lock().unwrap_or_else(|e| e.into_inner());
            origins
                .iter()
                .filter(|(name, _)| cache.contains_key(*name))
                .filter_map(|(name, origin)| match origin {
                    Origin::File(file) => Some((name.clone(), (**file).clone())),
                    _ => None,
                })
                .collect()
        };
        let mut due = Vec::new();
        for (name, mut file) in watched {
            // Asked without holding a lock: a network drive may be slow.
            let now = stamp_of(&file.spec);
            let settled = now == file.seen;
            file.seen = now;
            if now == Some(file.served) {
                file.refused = None; // put back as it was
            }
            let known = file.refused.as_ref().is_some_and(|(at, _)| *at == now);
            if settled && now != Some(file.served) && !known {
                due.push((name.clone(), file.clone()));
            }
            self.keep_origin(&name, file);
        }
        if due.is_empty() {
            return Vec::new();
        }
        due.sort_by(|a, b| a.0.cmp(&b.0));

        // Uploads and model changes wait; people's queries carry on.
        let _adding = self.adding.lock().unwrap_or_else(|e| e.into_inner());
        let conn = match self.conn.lock().unwrap_or_else(|e| e.into_inner()).try_clone() {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("beam: changed files not reloaded: {e}");
                return Vec::new();
            }
        };
        let mut done = Vec::new();
        let mut ready = Vec::new();
        for (name, mut file) in due {
            let built = self.next_copy(&conn, dir, &name, &file);
            let _ = conn.execute_batch(&format!("DROP VIEW IF EXISTS {}", quote_ident(NEXT)));
            match built {
                Ok(Some(copy)) => {
                    file.served = file.seen.unwrap_or(file.served);
                    file.refused = None;
                    ready.push((name, file, copy));
                }
                Ok(None) => {} // changed again while it was read: next time
                Err(why) => {
                    file.refused = Some((file.seen, why.clone()));
                    self.keep_origin(&name, file);
                    done.push(Reloaded {
                        dataset: name,
                        problem: Some(why),
                    });
                }
            }
        }
        if !ready.is_empty() {
            match self.move_over(&conn, dir, &ready) {
                Ok(()) => done.extend(
                    ready
                        .into_iter()
                        .map(|(dataset, _, _)| Reloaded { dataset, problem: None }),
                ),
                // Nothing moved. The files still differ, so the next call tries again.
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    eprintln!("beam: changed files not reloaded: {e}");
                }
            }
        }
        done
    }

    fn keep_origin(&self, name: &str, file: FileOrigin) {
        self.origins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), Origin::File(Box::new(file)));
    }

    /// Reads the new version of a file into a copy of its own. `None` when
    /// the file changed meanwhile; an error says why it cannot take over.
    fn next_copy(
        &self,
        conn: &Connection,
        dir: &Path,
        name: &str,
        file: &FileOrigin,
    ) -> Result<Option<PathBuf>, String> {
        let unread = |_| format!("The file behind {name} has changed but could not be read.");
        let Some(path) = spec_path(&file.spec).and_then(|p| p.canonicalize().ok()) else {
            return Err(format!("The file behind {name} could not be found."));
        };
        if path != file.real {
            return Err(format!(
                "The file behind {name} is now a link to another file, which is read after a restart."
            ));
        }
        let plain = reader(&path, file.format).ok_or_else(|| unread(()))?;
        let found = match declared(conn, &plain) {
            Ok(found) => found,
            Err(_) if stamp_of(&file.spec) != file.seen => return Ok(None),
            Err(_) => return Err(unread(())),
        };
        let only_in = |a: &[(String, String)], b: &[(String, String)]| -> Vec<String> {
            let has = |n: &str| b.iter().any(|(other, _)| other == n);
            a.iter().filter(|(n, _)| !has(n)).map(|(n, _)| n.clone()).collect()
        };
        let (gone, new) = (only_in(&file.columns, &found), only_in(&found, &file.columns));
        if !gone.is_empty() || !new.is_empty() || found.len() != file.columns.len() {
            let list = |what: &str, names: &[String]| match names {
                [] => String::new(),
                names => format!(
                    " {what}: {}.",
                    names.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                ),
            };
            return Err(format!(
                "The file behind {name} has changed and its columns are different.{}{} Restart Open Beam to use the new columns.",
                list("Gone", &gone),
                list("New", &new)
            ));
        }
        // A CSV says nothing about kinds of value, so they are told, not
        // guessed: one odd file must not turn a number column into text.
        let source = match file.format {
            Format::Csv => {
                let types: Vec<String> = file
                    .columns
                    .iter()
                    .map(|(column, ty)| format!("{}: {}", quote_literal(column), quote_literal(ty)))
                    .collect();
                let path = quote_literal(path.to_str().ok_or_else(|| unread(()))?);
                format!("read_csv({path}, types = {{{}}})", types.join(", "))
            }
            Format::Parquet => plain,
        };
        let differ: Vec<String> = found
            .iter()
            .filter(|f| !file.columns.contains(f))
            .map(|(n, _)| n.clone())
            .take(5)
            .collect();
        let misfit = || {
            let which = if differ.is_empty() {
                String::new()
            } else {
                format!(" Check: {}.", differ.join(", "))
            };
            format!(
                "The file behind {name} has changed and some values no longer fit their column.{which} \
                 Correct the file, or restart Open Beam to read its columns afresh."
            )
        };
        let next = DatasetSpec {
            name: NEXT.to_string(),
            ..file.spec.clone()
        };
        let built = (|| {
            let made = create_view(conn, &next, &source)?;
            if self.dataset(name).is_none_or(|old| old.columns != made.columns) {
                return Ok(None);
            }
            // Read as told, a file can differ from the same file read afresh
            // at a start, so the two never share a copy.
            let flags = format!("{:?}|{:?}|{:?}", file.format, file.spec.key, file.columns);
            let path = spec_path(&file.spec).ok_or_else(|| EngineError::UnknownFormat(name.to_string()))?;
            let key = cache_key(path, &flags).ok_or_else(|| EngineError::UploadDir(dir.to_path_buf()))?;
            write_copy(conn, dir, name, &made, key).map(Some)
        })();
        match built {
            // Whatever was read may be half of one version and half of the next.
            _ if stamp_of(&file.spec) != file.seen => {
                if let Ok(Some(copy)) = built {
                    let _ = std::fs::remove_file(copy);
                }
                Ok(None)
            }
            Ok(Some(copy)) => Ok(Some(copy)),
            Ok(None) => Err(misfit()),
            Err(e @ EngineError::UploadDir(_)) => {
                eprintln!("beam: dataset '{name}' not reloaded: {e}");
                Err(format!(
                    "The file behind {name} has changed but its copy could not be stored."
                ))
            }
            Err(e) => {
                eprintln!("beam: dataset '{name}' not reloaded: {e}");
                Err(misfit())
            }
        }
    }

    /// Points every dataset at its new copy, joins included, in one
    /// transaction: a query sees all of the old data or all of the new.
    fn move_over(
        &self,
        conn: &Connection,
        dir: &Path,
        ready: &[(String, FileOrigin, PathBuf)],
    ) -> Result<(), EngineError> {
        let mut copies: std::collections::HashMap<String, PathBuf> =
            self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut moved = Vec::new();
        conn.execute_batch("BEGIN TRANSACTION")?;
        for (name, _, copy) in ready {
            point_at(conn, name, copy)?;
            copies.insert(name.clone(), copy.clone());
            moved.push(name.clone());
        }
        let origins = self.origins.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // In the order they were made, so a join of a join follows its own.
        for set in self.datasets() {
            let Some(Origin::Joined([from, to], sql)) = origins.get(&set.name) else {
                continue;
            };
            let kept = copies.contains_key(&set.name);
            if !kept || !(moved.contains(from) || moved.contains(to)) {
                continue;
            }
            let Some(key) = join_key(&copies, from, to, sql) else {
                continue;
            };
            conn.execute_batch(&format!("DROP VIEW IF EXISTS {}", quote_ident(NEXT)))?;
            let spec = DatasetSpec {
                name: NEXT.to_string(),
                source: Source::Query(sql.clone()),
                key: None,
            };
            let next = create_view(conn, &spec, &format!("({sql}) AS query"))?;
            let copy = write_copy(conn, dir, &set.name, &next, key)?;
            point_at(conn, &set.name, &copy)?;
            copies.insert(set.name.clone(), copy);
            moved.push(set.name);
        }
        conn.execute_batch(&format!("DROP VIEW IF EXISTS {}", quote_ident(NEXT)))?;
        // Held across the commit, so nobody pairs the new data with the old version.
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch("COMMIT")?;
        let mut retired = self.retired.lock().unwrap_or_else(|e| e.into_inner());
        for name in &moved {
            if let Some(old) = cache.get(name).filter(|old| copies.get(name) != Some(*old)) {
                retired.push((Instant::now(), old.clone()));
            }
        }
        // A file put back as it was takes up its old copy again.
        retired.retain(|(_, path)| !copies.values().any(|used| used == path));
        *cache = copies;
        let mut origins = self.origins.lock().unwrap_or_else(|e| e.into_inner());
        for (name, file, _) in ready {
            origins.insert(name.clone(), Origin::File(Box::new(file.clone())));
        }
        self.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// Deletes copies replaced long enough ago that no query still reads them.
    fn delete_retired(&self) {
        // Not while a copy is being made: it may be one of these, taken up again.
        let Ok(_adding) = self.adding.try_lock() else { return };
        let limit = Duration::from_millis(self.query_timeout_ms.load(std::sync::atomic::Ordering::Relaxed));
        let age = limit * 2 + Duration::from_secs(60);
        self.retired
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(since, path)| since.elapsed() < age || std::fs::remove_file(path).is_err() && path.exists());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Site {
        dir: tempfile::TempDir,
        engine: Engine,
    }

    const ORDERS: &str = "id,who,units\n1,a,10\n2,b,20\n";
    const PEOPLE: &str = "who,name\na,Ann\nb,Bob\n";

    /// Two files, a query over one, and a join of both.
    fn open(dir: tempfile::TempDir) -> Site {
        let file = |name: &str| DatasetSpec {
            name: name.into(),
            source: Source::File {
                path: dir.path().join(format!("{name}.csv")),
                format: None,
            },
            key: None,
        };
        let total = DatasetSpec {
            name: "total".into(),
            source: Source::Query("SELECT sum(units) AS units FROM Orders".into()),
            key: None,
        };
        let specs = [file("orders"), file("people"), total];
        let engine = Engine::open_with_uploads(&specs, Some(&dir.path().join("up"))).unwrap();
        engine
            .add_lookup("named", "orders", "who", "people", "who", "p")
            .unwrap();
        Site { dir, engine }
    }

    fn site() -> Site {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("orders.csv"), ORDERS).unwrap();
        fs::write(dir.path().join("people.csv"), PEOPLE).unwrap();
        open(dir)
    }

    impl Site {
        /// Writes a file with a time of its own, as edits minutes apart have.
        fn write(&self, name: &str, text: &str, minute: u64) {
            let path = self.dir.path().join(name);
            fs::write(&path, text).unwrap();
            let when = SystemTime::now() + Duration::from_secs(60 * minute);
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(when)
                .unwrap();
        }

        fn ask(&self, sql: &str) -> String {
            let rows = self.engine.query(sql, &[], 1).unwrap();
            rows.iter()
                .map(|r| r[0].to_string().replace('"', ""))
                .collect::<Vec<_>>()
                .join(",")
        }

        fn problem(&self, name: &str) -> String {
            self.engine.freshness(name).unwrap().problem.unwrap_or_default()
        }

        /// Looks twice: a file must be the same at two looks in a row.
        fn settle(&self) -> Vec<Reloaded> {
            assert_eq!(self.engine.reload_changed(), []);
            self.engine.reload_changed()
        }
    }

    #[test]
    fn a_changed_file_reaches_every_dataset_made_from_it_at_once() {
        let site = site();
        let names = ["orders", "people", "total", "named"];
        let before = names.map(|n| site.engine.version(n));
        let generation = site.engine.generation();
        assert_eq!(site.settle(), [], "nothing changed");
        assert_eq!(names.map(|n| site.engine.version(n)), before);

        site.write("orders.csv", "id,who,units\n1,b,11\n2,b,20\n3,a,30\n", 1);
        let done = site.settle();
        assert_eq!(done.len(), 1);
        assert_eq!((done[0].dataset.as_str(), &done[0].problem), ("orders", &None));
        assert_eq!(site.ask("SELECT units FROM orders ORDER BY _row"), "11,20,30");
        assert_eq!(site.ask("SELECT units FROM total"), "61");
        assert_eq!(site.ask("SELECT p_name FROM named ORDER BY _row"), "Bob,Bob,Ann");
        assert!(site.engine.generation() > generation);
        let after = names.map(|n| site.engine.version(n));
        let changed: Vec<bool> = (0..4).map(|i| before[i] != after[i]).collect();
        assert_eq!(changed, [true, false, true, true]);
        assert_eq!(site.settle(), [], "once is enough");

        // The date served is the file's; a made dataset is as old as its oldest file.
        let time = |name: &str| fs::metadata(site.dir.path().join(name)).unwrap().modified().unwrap();
        assert_eq!(site.engine.freshness("orders").unwrap().changed, time("orders.csv"));
        assert_eq!(site.engine.freshness("total").unwrap().changed, time("orders.csv"));
        assert_eq!(site.engine.freshness("named").unwrap().changed, time("people.csv"));
        assert_eq!(site.engine.freshness("nothing"), None);
    }

    #[test]
    fn a_file_still_being_written_is_left_until_it_stops_changing() {
        let site = site();
        for minute in 1..4 {
            site.write("orders.csv", &format!("id,who,units\n1,a,{minute}\n"), minute);
            assert_eq!(site.engine.reload_changed(), []);
            assert_eq!(site.ask("SELECT units FROM total"), "30");
        }
        assert_eq!(site.engine.reload_changed().len(), 1);
        assert_eq!(site.ask("SELECT units FROM total"), "3");
    }

    #[test]
    fn a_file_that_no_longer_fits_changes_nothing_and_says_why() {
        let site = site();
        let version = site.engine.version("named");
        for (minute, text, words) in [
            (1, "id,person,units\n1,a,1\n", "Gone: who. New: person."),
            (
                2,
                "id,who,units\n1,a,lots\n",
                "no longer fit their column. Check: units.",
            ),
            (3, "", "The file behind orders has changed"),
        ] {
            site.write("orders.csv", text, minute);
            let done = site.settle();
            assert_eq!(done.len(), 1, "{words}");
            assert!(site.problem("orders").contains(words), "{}", site.problem("orders"));
            assert_eq!(
                site.problem("named"),
                site.problem("orders"),
                "said wherever it is used"
            );
            assert!(!site.problem("orders").contains("csv"), "no paths");
            assert_eq!(site.settle(), [], "said once");
            assert_eq!(site.ask("SELECT units FROM orders ORDER BY _row"), "10,20");
        }
        fs::remove_file(site.dir.path().join("orders.csv")).unwrap();
        assert_eq!(site.settle().len(), 1);
        assert!(site.problem("orders").contains("could not be found"));
        assert_eq!(site.engine.version("named"), version);
        assert_eq!(site.ask("SELECT units FROM total"), "30");

        // A good file clears it.
        site.write("orders.csv", "id,who,units\n1,a,5\n", 4);
        assert_eq!(site.settle()[0].problem, None);
        assert_eq!(
            (
                site.problem("orders").as_str(),
                site.ask("SELECT units FROM total").as_str()
            ),
            ("", "5")
        );
    }

    #[test]
    fn columns_keep_their_kind_whatever_the_new_values_look_like() {
        let site = site();
        // Every name now looks like a number; the column stays text.
        site.write("people.csv", "who,name\na,7\nb,8\n", 1);
        assert_eq!(site.settle()[0].problem, None);
        assert_eq!(site.ask("SELECT p_name FROM named ORDER BY _row"), "7,8");
        assert_eq!(site.ask("SELECT typeof(name) FROM people LIMIT 1"), "VARCHAR");
        // A restart reads the file afresh, and never takes up that copy.
        let site = open(site.dir);
        assert_eq!(site.ask("SELECT typeof(name) FROM people LIMIT 1"), "BIGINT");
        assert_eq!(site.engine.dataset("people").unwrap().columns[2].ty, ColumnType::Int64);
    }

    #[test]
    fn a_file_put_back_as_it_was_and_old_copies() {
        let site = site();
        let copies = || {
            fs::read_dir(site.dir.path().join("up").join(CACHE_DIR))
                .unwrap()
                .count()
        };
        site.write("orders.csv", "id,who,units\n1,a,7\n", 1);
        site.settle();
        assert_eq!(copies(), 5, "the replaced copies stay for queries still reading them");
        site.write("orders.csv", "id,who,units\n1,a,8\n", 2);
        site.settle();
        site.write("orders.csv", "id,who,units\n1,a,9\n", 3);
        // Long after, they go, and only they.
        for (since, _) in site.engine.retired.lock().unwrap().iter_mut() {
            *since = since.checked_sub(Duration::from_secs(61)).unwrap();
        }
        site.engine.set_query_timeout(Duration::ZERO);
        site.settle();
        site.engine.set_query_timeout(DEFAULT_QUERY_TIMEOUT);
        assert_eq!(copies(), 5);
        assert_eq!(site.ask("SELECT units FROM named"), "9");
        assert_eq!(site.engine.prune_cache(), 2);
        assert_eq!(site.ask("SELECT units FROM named"), "9");
    }

    #[test]
    fn queries_running_meanwhile_see_one_version_or_the_other() {
        let site = site();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        // The file's rows and the join's always agree.
                        let gap = "SELECT (SELECT sum(units) FROM orders) - (SELECT sum(units) FROM named)";
                        assert_eq!(site.ask(gap), "0");
                    }
                });
            }
            for minute in 1..15 {
                site.write("orders.csv", &format!("id,who,units\n1,a,{minute}\n2,b,5\n"), minute);
                assert_eq!(site.settle().len(), 1);
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }
}
