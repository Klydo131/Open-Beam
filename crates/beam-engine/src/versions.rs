//! New versions of an uploaded dataset: what would change, and changing it.
//!
//! A new file never replaces the old one unseen. [`Engine::compare_version`]
//! says which rows are new, gone or different, and splits the change of
//! every total into those three parts, so that
//! `before - removed + added + changed = after` for each. Only then does
//! [`Engine::replace_upload`] serve the new file, in one step.

use super::*;

/// Changed rows shown one by one.
const EXAMPLES: usize = 10;
/// Columns tried as the one that tells rows apart.
const MAX_KEYS_TRIED: usize = 8;

/// How the total of a number column moves from one version to the next.
#[derive(Debug, Clone, PartialEq)]
pub struct Total {
    pub column: String,
    pub before: f64,
    /// The total of the rows only the old version has.
    pub removed: f64,
    /// The total of the rows only the new version has.
    pub added: f64,
    /// What rows in both versions add or take away.
    pub changed: f64,
    pub after: f64,
}

/// One row that is in both versions with different values: what identifies
/// it, then the column, old value and new value of each difference.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangedRow {
    pub key: String,
    pub cells: Vec<(String, Option<String>, Option<String>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub rows_before: u64,
    pub rows_after: u64,
    /// The column rows are matched by. Without one, a row that differs in
    /// any way counts as one removed and one added.
    pub key: Option<String>,
    /// Columns that could be it: never empty or repeated in either version.
    pub keys: Vec<String>,
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
    pub totals: Vec<Total>,
    /// Columns with differences in matched rows, and in how many.
    pub changed_columns: Vec<(String, u64)>,
    pub examples: Vec<ChangedRow>,
}

impl Comparison {
    /// The same differences, told from the other version's side.
    pub fn reversed(mut self) -> Self {
        std::mem::swap(&mut self.rows_before, &mut self.rows_after);
        std::mem::swap(&mut self.added, &mut self.removed);
        for total in &mut self.totals {
            std::mem::swap(&mut total.before, &mut total.after);
            std::mem::swap(&mut total.added, &mut total.removed);
            total.changed = -total.changed;
        }
        for (_, was, now) in self.examples.iter_mut().flat_map(|row| &mut row.cells) {
            std::mem::swap(was, now);
        }
        self
    }

    pub fn is_same(&self) -> bool {
        self.added + self.removed + self.changed == 0
    }
}

fn is_number(ty: ColumnType) -> bool {
    matches!(
        ty,
        ColumnType::Int32 | ColumnType::Int64 | ColumnType::Float64 | ColumnType::Decimal { .. }
    )
}

fn kind(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::Boolean => "yes / no",
        ColumnType::Text => "text",
        ColumnType::Date => "dates",
        ColumnType::Timestamp => "dates with times",
        _ => "numbers",
    }
}

fn shown(columns: &[Column]) -> impl Iterator<Item = &Column> {
    columns.iter().filter(|c| c.name != ROW_KEY)
}

/// Why `new` cannot stand in for `old`, if it cannot: charts, saved views
/// and workbooks name these columns and count on their kind.
fn misfit(old: &Dataset, new: &Dataset) -> Option<String> {
    let only = |a: &Dataset, b: &Dataset| -> Vec<String> {
        shown(&a.columns)
            .filter(|c| !b.columns.iter().any(|other| other.name == c.name))
            .map(|c| c.name.clone())
            .collect()
    };
    let list = |names: &[String]| names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    let (gone, added) = (only(old, new), only(new, old));
    if !gone.is_empty() || !added.is_empty() {
        let mut parts = Vec::new();
        if !gone.is_empty() {
            parts.push(format!("Missing from the new file: {}.", list(&gone)));
        }
        if !added.is_empty() {
            parts.push(format!("Only in the new file: {}.", list(&added)));
        }
        return Some(format!("The columns are different. {}", parts.join(" ")));
    }
    shown(&old.columns).find_map(|was| {
        let now = new.columns.iter().find(|c| c.name == was.name)?;
        let fits = was.ty == now.ty || is_number(was.ty) && is_number(now.ty);
        (!fits).then(|| {
            format!(
                "Column {} holds {} now and would hold {} with the new file.",
                was.name,
                kind(was.ty),
                kind(now.ty)
            )
        })
    })
}

impl Engine {
    /// Reads `file` as a version of `old` under the name `view`. Columns
    /// that were text stay text, whatever this file's values look like; the
    /// clean-up returned says so, for every later read.
    fn version_view(
        &self,
        conn: &Connection,
        old: &Dataset,
        view: &str,
        file: &str,
        format: Format,
        cleaning: &Cleaning,
    ) -> Result<(DatasetSpec, Dataset, Cleaning), EngineError> {
        let (path, base) = self.upload_source(&old.name, file, format)?;
        if format == Format::Parquet {
            Self::unpacked_size_checked(conn, &path)?;
        }
        let spec = DatasetSpec {
            name: view.to_string(),
            source: Source::File {
                path: path.clone(),
                format: Some(format),
            },
            key: None,
        };
        let read = |cleaning: &Cleaning| {
            let base = Self::upload_base(conn, &path, base.clone(), format, cleaning)?;
            let source = positioned_source(conn, &base, cleaning.clone())?;
            conn.execute_batch(&format!("DROP VIEW IF EXISTS {}", quote_ident(view)))?;
            create_view(conn, &spec, &source)
        };
        // A tidied column must be there before it can be tidied.
        let names = read(&Cleaning {
            strict_dates: cleaning.strict_dates,
            ..Cleaning::default()
        })?;
        let absent = |column: &str| !names.columns.iter().any(|c| c.name == column);
        if cleaning.read_as.iter().any(|(column, _)| absent(column)) {
            let why = misfit(old, &names).unwrap_or_default();
            return Err(EngineError::Misfit(why));
        }
        let mut cleaning = cleaning.clone();
        if format == Format::Csv {
            for was in shown(&old.columns).filter(|c| c.ty == ColumnType::Text) {
                let differs = names.columns.iter().any(|c| c.name == was.name && c.ty != was.ty);
                if differs && !cleaning.read_as.iter().any(|(column, _)| *column == was.name) {
                    cleaning.read_as.push((was.name.clone(), ReadAs::Text));
                }
            }
        }
        let new = read(&cleaning).map_err(|e| match e {
            EngineError::InvalidQuery { reason, .. } => EngineError::Misfit(format!("{reason}.")),
            e => e,
        })?;
        match misfit(old, &new) {
            Some(why) => Err(EngineError::Misfit(why)),
            None => Ok((spec, new, cleaning)),
        }
    }

    /// What would change if `file` became the dataset `name`. Rows are
    /// matched by `key` if it can tell them apart, or else by the column
    /// that leaves most as it was.
    pub fn compare_version(
        &self,
        name: &str,
        file: &str,
        format: Format,
        cleaning: &Cleaning,
        key: Option<&str>,
    ) -> Result<Comparison, EngineError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let old = self
            .dataset(name)
            .filter(|d| d.uploaded)
            .ok_or_else(|| EngineError::InvalidName(name.to_string()))?;
        let view = format!("__version_{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner()).try_clone()?;
        let result = self.within_time_limit(&conn, "version comparison", || {
            let (_, new, _) = self.version_view(&conn, &old, &view, file, format, cleaning)?;
            compare(&conn, &old, &new, key)
        });
        let _ = conn.execute_batch(&format!("DROP VIEW IF EXISTS {}", quote_ident(&view)));
        result
    }

    /// Serves `file` as the uploaded dataset `name` from now on, in one
    /// step: a query sees the old file or the new one. The old file is left
    /// for the caller. Returns the clean-up to read the new file with.
    pub fn replace_upload(
        &self,
        name: &str,
        file: &str,
        format: Format,
        cleaning: &Cleaning,
    ) -> Result<Cleaning, EngineError> {
        const VIEW: &str = "beam next version";
        let dir = self.upload_dir.as_deref().ok_or(EngineError::UploadsDisabled)?;
        let _adding = self.adding.lock().unwrap_or_else(|e| e.into_inner());
        let old = self
            .dataset(name)
            .filter(|d| d.uploaded)
            .ok_or_else(|| EngineError::InvalidName(name.to_string()))?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner()).try_clone()?;
        let built: Result<_, EngineError> = (|| {
            let (spec, new, cleaning) = self.version_view(&conn, &old, VIEW, file, format, cleaning)?;
            let key = spec_path(&spec)
                .and_then(|path| cache_key(path, &upload_flags(format, &cleaning)))
                .ok_or_else(|| EngineError::UploadDir(dir.to_path_buf()))?;
            let copy = write_copy(&conn, dir, name, &new, key)?;
            Ok((new, cleaning, copy))
        })();
        let _ = conn.execute_batch(&format!("DROP VIEW IF EXISTS {}", quote_ident(VIEW)));
        let (new, cleaning, copy) = built?;
        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            point_at(&conn, name, &copy)?;
            let replaced = cache.insert(name.to_string(), copy.clone());
            let mut retired = self.retired.lock().unwrap_or_else(|e| e.into_inner());
            retired.retain(|(_, path)| *path != copy);
            if let Some(replaced) = replaced.filter(|path| *path != copy) {
                retired.push((std::time::Instant::now(), replaced));
            }
        }
        let mut datasets = self.datasets.write().unwrap_or_else(|e| e.into_inner());
        if let Some(dataset) = datasets.iter_mut().find(|d| d.name == name) {
            dataset.columns = new.columns;
        }
        drop(datasets);
        self.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(cleaning)
    }
}

/// The columns that tell rows apart in both versions, best first: the one
/// by which most cells stay as they were. A row number that is dealt out
/// again with every export matches many rows too, but the wrong ones.
fn usable_keys(conn: &Connection, old: &Dataset, new: &Dataset) -> Result<Vec<String>, EngineError> {
    let (o, n) = (quote_ident(&old.name), quote_ident(&new.name));
    let mut candidates: Vec<&str> = shown(&old.columns)
        .filter(|c| {
            matches!(
                c.ty,
                ColumnType::Text | ColumnType::Int32 | ColumnType::Int64 | ColumnType::Date
            )
        })
        .filter(|c| new.columns.iter().any(|other| other.name == c.name && other.ty == c.ty))
        .map(|c| c.name.as_str())
        .collect();
    // An estimate over all columns at once rules most of them out cheaply.
    for table in [&o, &n] {
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let parts: Vec<String> = candidates
            .iter()
            .map(|c| {
                format!(
                    "count({0}) = count(*) AND approx_count_distinct({0}) >= 0.8 * count(*)",
                    quote_ident(c)
                )
            })
            .collect();
        let keep: Vec<bool> = conn.query_row(&format!("SELECT {} FROM {table}", parts.join(", ")), [], |row| {
            (0..parts.len()).map(|i| row.get(i)).collect()
        })?;
        candidates = candidates
            .into_iter()
            .zip(keep)
            .filter_map(|(c, keep)| keep.then_some(c))
            .collect();
    }
    let mut keys = Vec::new();
    for column in candidates.into_iter().take(MAX_KEYS_TRIED) {
        let c = quote_ident(column);
        let unique: bool = conn.query_row(
            &format!(
                "SELECT (SELECT count(DISTINCT {c}) = count(*) FROM {o}) AND (SELECT count(DISTINCT {c}) = count(*) FROM {n})"
            ),
            [],
            |row| row.get(0),
        )?;
        if !unique {
            continue;
        }
        let same: Vec<String> = shown(&old.columns)
            .filter(|other| other.name != column)
            .map(|other| {
                format!(
                    "count(*) FILTER (WHERE o.{0} IS NOT DISTINCT FROM n.{0})",
                    quote_ident(&other.name)
                )
            })
            .collect();
        let (matched, same): (i64, i64) = conn.query_row(
            &format!(
                "SELECT count(*), {} FROM {o} AS o JOIN {n} AS n ON o.{c} = n.{c}",
                if same.is_empty() {
                    "0".to_string()
                } else {
                    same.join(" + ")
                }
            ),
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if matched > 0 {
            keys.push((same, matched, column.to_string()));
        }
    }
    keys.sort_by_key(|(same, matched, _)| std::cmp::Reverse((*same, *matched))); // stable: earlier columns first
    Ok(keys.into_iter().map(|(_, _, column)| column).collect())
}

fn compare(conn: &Connection, old: &Dataset, new: &Dataset, wanted: Option<&str>) -> Result<Comparison, EngineError> {
    let keys = usable_keys(conn, old, new)?;
    let key = wanted
        .and_then(|w| keys.iter().find(|k| *k == w))
        .or_else(|| keys.first())
        .cloned();
    let columns: Vec<String> = shown(&old.columns).map(|c| c.name.clone()).collect();
    let numbers: Vec<String> = shown(&old.columns)
        .filter(|c| is_number(c.ty) && Some(&c.name) != key.as_ref())
        .map(|c| c.name.clone())
        .collect();
    let list = |prefix: &str| -> String {
        let all: Vec<String> = columns.iter().map(|c| format!("{prefix}{}", quote_ident(c))).collect();
        all.join(", ")
    };
    let (o, n) = (quote_ident(&old.name), quote_ident(&new.name));
    // Each side of the join says it is there, so an absent row is never
    // mistaken for one whose cells are empty.
    let (joined, others): (String, Vec<&String>) = match &key {
        Some(key) => (
            format!(
                "(SELECT 1 AS here, {0} FROM {o}) AS o FULL JOIN (SELECT 1 AS here, {0} FROM {n}) AS n ON o.{1} = n.{1}",
                list(""),
                quote_ident(key)
            ),
            columns.iter().filter(|c| *c != key).collect(),
        ),
        // Rows both versions have, as often as both have them, cancel out.
        None => (
            format!(
                "(SELECT 1 AS here, {0} FROM (SELECT {0} FROM {o} EXCEPT ALL SELECT {0} FROM {n})) AS o \
                 FULL JOIN (SELECT 1 AS here, {0} FROM (SELECT {0} FROM {n} EXCEPT ALL SELECT {0} FROM {o})) AS n ON false",
                list("")
            ),
            Vec::new(),
        ),
    };
    let differs = |c: &str| format!("o.{0} IS DISTINCT FROM n.{0}", quote_ident(c));
    let any = match others.as_slice() {
        [] => "false".to_string(),
        others => others.iter().map(|c| differs(c)).collect::<Vec<_>>().join(" OR "),
    };
    const BOTH: &str = "o.here IS NOT NULL AND n.here IS NOT NULL";
    let mut parts = vec![
        "count(*) FILTER (WHERE o.here IS NULL)".to_string(),
        "count(*) FILTER (WHERE n.here IS NULL)".to_string(),
        format!("count(*) FILTER (WHERE {BOTH} AND ({any}))"),
    ];
    for c in &others {
        parts.push(format!("count(*) FILTER (WHERE {BOTH} AND {})", differs(c)));
    }
    let counts: Vec<i64> = conn.query_row(&format!("SELECT {} FROM {joined}", parts.join(", ")), [], |row| {
        (0..parts.len()).map(|i| row.get(i)).collect()
    })?;

    let rows = |table: &str| -> Result<u64, EngineError> {
        let rows: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))?;
        Ok(rows as u64)
    };
    let sums = |from: &str, wanted: Vec<String>| -> Result<Vec<f64>, EngineError> {
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let parts: Vec<String> = wanted
            .iter()
            .map(|w| format!("coalesce(CAST({w} AS DOUBLE), 0)"))
            .collect();
        Ok(
            conn.query_row(&format!("SELECT {} FROM {from}", parts.join(", ")), [], |row| {
                (0..parts.len()).map(|i| row.get(i)).collect()
            })?,
        )
    };
    let whole = |table: &str| {
        sums(
            table,
            numbers.iter().map(|c| format!("sum({})", quote_ident(c))).collect(),
        )
    };
    let (before, after) = (whole(&o)?, whole(&n)?);
    let moves = sums(
        &joined,
        numbers
            .iter()
            .flat_map(|c| {
                let c = quote_ident(c);
                [
                    format!("sum(o.{c}) FILTER (WHERE n.here IS NULL)"),
                    format!("sum(n.{c}) FILTER (WHERE o.here IS NULL)"),
                    format!("sum(coalesce(n.{c}, 0) - coalesce(o.{c}, 0)) FILTER (WHERE {BOTH})"),
                ]
            })
            .collect(),
    )?;
    let totals = numbers
        .into_iter()
        .enumerate()
        .map(|(i, column)| Total {
            column,
            before: before[i],
            removed: moves[3 * i],
            added: moves[3 * i + 1],
            changed: moves[3 * i + 2],
            after: after[i],
        })
        .collect();

    let mut examples = Vec::new();
    if let Some(key) = key.as_ref().filter(|_| counts[2] > 0) {
        let text = |side: &str, c: &str| format!("CAST({side}.{} AS VARCHAR)", quote_ident(c));
        let mut wanted = vec![text("o", key)];
        for c in &others {
            wanted.extend([differs(c), text("o", c), text("n", c)]);
        }
        let mut statement = conn.prepare(&format!(
            "SELECT {} FROM {joined} WHERE {BOTH} AND ({any}) ORDER BY o.{} LIMIT {EXAMPLES}",
            wanted.join(", "),
            quote_ident(key)
        ))?;
        let found = statement.query_map([], |row| {
            let mut cells = Vec::new();
            for (i, c) in others.iter().enumerate() {
                if row.get(1 + 3 * i)? {
                    cells.push((c.to_string(), row.get(2 + 3 * i)?, row.get(3 + 3 * i)?));
                }
            }
            Ok(ChangedRow {
                key: row.get(0)?,
                cells,
            })
        })?;
        examples = found.collect::<Result<_, _>>()?;
    }
    Ok(Comparison {
        rows_before: rows(&o)?,
        rows_after: rows(&n)?,
        added: counts[0] as u64,
        removed: counts[1] as u64,
        changed: counts[2] as u64,
        changed_columns: others
            .iter()
            .zip(&counts[3..])
            .filter(|(_, n)| **n > 0)
            .map(|(c, n)| (c.to_string(), *n as u64))
            .collect(),
        key,
        keys,
        totals,
        examples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const OLD: &str = "id,who,units,code\n1,a,10,x\n2,b,20,x\n3,c,30,y\n";

    struct Site {
        dir: tempfile::TempDir,
        engine: Engine,
    }

    fn site(old: &str, cleaning: &Cleaning) -> Site {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open_with_uploads(&[], Some(dir.path())).unwrap();
        fs::write(dir.path().join("old.csv"), old).unwrap();
        engine
            .add_upload_cleaned("orders", "old.csv", Format::Csv, cleaning.clone())
            .unwrap();
        Site { dir, engine }
    }

    impl Site {
        fn compare(&self, new: &str, key: Option<&str>) -> Result<Comparison, EngineError> {
            fs::write(self.dir.path().join("new.csv"), new).unwrap();
            self.engine
                .compare_version("orders", "new.csv", Format::Csv, &Cleaning::default(), key)
        }

        fn ask(&self, sql: &str) -> String {
            let rows = self.engine.query(sql, &[], 1).unwrap();
            let text: Vec<String> = rows.iter().map(|r| r[0].to_string().replace('"', "")).collect();
            text.join(",")
        }
    }

    fn plain() -> Site {
        site(OLD, &Cleaning::default())
    }

    #[test]
    fn a_comparison_says_what_moved_each_total() {
        let site = plain();
        let new = "id,who,units,code\n4,d,5.5,y\n3,c,,y\n2,b,25,z\n";
        let found = site.compare(new, None).unwrap();
        assert_eq!(found.key.as_deref(), Some("id"));
        assert_eq!((found.rows_before, found.rows_after), (3, 3));
        assert_eq!((found.added, found.removed, found.changed), (1, 1, 2));
        assert_eq!(
            found.totals,
            [Total {
                column: "units".into(),
                before: 60.0,
                removed: 10.0,
                added: 5.5,
                changed: -25.0, // 20 to 25, and 30 to empty
                after: 30.5,
            }]
        );
        assert_eq!(found.changed_columns, [("units".into(), 2), ("code".into(), 1)]);
        assert_eq!(found.examples[0].key, "2");
        assert_eq!(found.examples[1].cells[0].0, "units");
        assert_eq!(found.examples[1].cells[0].2, None, "an emptied cell");
        // Comparing changes nothing, and leaves nothing behind.
        assert_eq!(site.ask("SELECT sum(units) FROM orders"), "60");
        assert_eq!(
            site.ask("SELECT count(*) FROM duckdb_views() WHERE view_name LIKE '%version%'"),
            "0"
        );

        let back = found.clone().reversed();
        assert_eq!((back.added, back.removed, back.changed), (1, 1, 2));
        let units = &back.totals[0];
        assert_eq!((units.before, units.removed, units.added), (30.5, 5.5, 10.0));
        assert_eq!((units.changed, units.after), (25.0, 60.0));
        assert_eq!(back.examples[1].cells[0].1, None);
        assert_eq!(back.reversed(), found);

        let same = site.compare(OLD, None).unwrap();
        assert!(same.is_same() && same.examples.is_empty());
    }

    #[test]
    fn rows_are_matched_by_the_column_that_keeps_most_as_it_was() {
        // `row` is numbered again in every export; `who` is what stays.
        let site = site("row,who,units\n1,a,10\n2,b,20\n3,c,30\n", &Cleaning::default());
        let new = "row,who,units\n1,b,20\n2,c,30\n";
        let found = site.compare(new, None).unwrap();
        assert_eq!(found.keys, ["who", "units", "row"]);
        assert_eq!((found.added, found.removed), (0, 1));
        assert_eq!(found.changed_columns, [("row".to_string(), 2)]);
        // Another choice is respected, one that cannot work is not.
        assert_eq!(site.compare(new, Some("row")).unwrap().key.as_deref(), Some("row"));
        assert_eq!(site.compare(new, Some("missing")).unwrap().key.as_deref(), Some("who"));
    }

    #[test]
    fn without_such_a_column_whole_rows_are_counted_and_totals_still_add_up() {
        let new = "id,who,units,code\n1,a,10,x\n1,a,10,x\n2,b,21,x\n";
        let found = plain().compare(new, Some("id")).unwrap();
        assert_eq!((&found.key, found.keys.len()), (&None, 0));
        assert_eq!((found.added, found.removed, found.changed), (2, 2, 0));
        let moved: Vec<_> = found
            .totals
            .iter()
            .map(|t| (t.column.as_str(), t.before, t.removed, t.added, t.changed, t.after))
            .collect();
        assert_eq!(
            moved,
            [("id", 6.0, 5.0, 3.0, 0.0, 4.0), ("units", 60.0, 50.0, 31.0, 0.0, 41.0)]
        );
    }

    #[test]
    fn a_repeated_row_that_is_no_longer_repeated_counts_as_gone() {
        let site = site("id,units\n1,10\n1,10\n2,20\n", &Cleaning::default());
        let found = site.compare("id,units\n1,10\n2,20\n", None).unwrap();
        assert_eq!((found.key, found.added, found.removed), (None, 0, 1));
        assert_eq!((found.totals[1].removed, found.totals[1].after), (10.0, 30.0));
    }

    #[test]
    fn a_tidied_column_is_tidied_even_when_the_new_values_need_none() {
        let cleaning = Cleaning {
            read_as: vec![("price".into(), ReadAs::NumberPoint)],
            ..Cleaning::default()
        };
        let site = site("id,price\n1,\"1,234.50\"\n2,$5\n", &cleaning);
        fs::write(site.dir.path().join("new.csv"), "id,price\n1,7\n2,8.5\n").unwrap();
        site.engine
            .replace_upload("orders", "new.csv", Format::Csv, &cleaning)
            .unwrap();
        assert_eq!(site.ask("SELECT sum(price) FROM orders"), "15.5");
    }

    #[test]
    fn a_date_read_day_first_is_not_guessed_another_way_in_the_new_file() {
        let cleaning = Cleaning {
            read_as: vec![("due".into(), ReadAs::DateDayFirst)],
            ..Cleaning::default()
        };
        let site = site("id,due\n1,25/12/2025\n2,03/04/2025\n", &cleaning);
        // Alone, these would be taken for month first.
        fs::write(site.dir.path().join("new.csv"), "id,due\n1,03/04/2026\n2,05/06/2026\n").unwrap();
        site.engine
            .replace_upload("orders", "new.csv", Format::Csv, &cleaning)
            .unwrap();
        assert_eq!(site.ask("SELECT min(due)::VARCHAR FROM orders"), "2026-04-03");
    }

    #[test]
    fn codes_keep_every_digit_when_every_new_one_looks_like_a_number() {
        let cleaning = Cleaning {
            strict_dates: true,
            ..Cleaning::default()
        };
        let site = site("code,sold\nA-1,2025-01-31\n0.7,2025-02-01\n", &cleaning);
        fs::write(
            site.dir.path().join("new.csv"),
            "code,sold\n1.10,2025-03-01\n0.7,2025-03-02\n",
        )
        .unwrap();
        let used = site
            .engine
            .replace_upload("orders", "new.csv", Format::Csv, &cleaning)
            .unwrap();
        assert_eq!(used.read_as, [("code".to_string(), ReadAs::Text)]);
        assert_eq!(site.ask("SELECT max(code) FROM orders"), "1.10");
        assert_eq!(site.ask("SELECT typeof(any_value(sold)) FROM orders"), "DATE");
    }

    #[test]
    fn one_repeat_among_many_is_enough_to_rule_a_column_out() {
        let rows = |last: u32| -> String {
            let line = |n: u32| format!("{},{}\n", if n == 40 { last } else { n }, n % 3);
            (1..=40).map(line).collect()
        };
        let site = site(&format!("id,units\n{}", rows(40)), &Cleaning::default());
        let found = site.compare(&format!("id,units\n{}", rows(39)), None).unwrap();
        assert_eq!((found.key, found.added, found.removed), (None, 1, 1));
    }

    #[test]
    fn a_file_that_does_not_fit_is_refused_in_words() {
        let site = plain();
        for (new, why) in [
            (
                "id,who,amount,code\n1,a,1,x\n",
                "The columns are different. Missing from the new file: units. Only in the new file: amount.",
            ),
            (
                "id,who,units,code\n1,a,many,x\n",
                "Column units holds numbers now and would hold text with the new file.",
            ),
        ] {
            let refused = |e: EngineError| matches!(&e, EngineError::Misfit(said) if said == why);
            assert!(refused(site.compare(new, None).unwrap_err()), "{why}");
            let replaced = site
                .engine
                .replace_upload("orders", "new.csv", Format::Csv, &Cleaning::default());
            assert!(refused(replaced.unwrap_err()), "{why}");
            assert_eq!(site.ask("SELECT sum(units) FROM orders"), "60");
        }
        assert!(site
            .engine
            .compare_version("orders", "../old.csv", Format::Csv, &Cleaning::default(), None)
            .is_err());
    }

    #[test]
    fn a_new_version_is_served_at_once_and_the_same_after_a_restart() {
        // `code` now looks like a number and `day` is written day first.
        let cleaning = Cleaning {
            strict_dates: true,
            read_as: vec![("day".into(), ReadAs::DateDayFirst)],
            ..Cleaning::default()
        };
        let site = site("day,units,code\n03/04/2024,10,x\n", &cleaning);
        let before = site.engine.version("orders");
        fs::write(
            site.dir.path().join("new.csv"),
            "day,units,code\n2024-05-01,1.5,7\n04/05/2024,2,8\n",
        )
        .unwrap();
        let used = site
            .engine
            .replace_upload("orders", "new.csv", Format::Csv, &cleaning)
            .unwrap();
        assert_eq!(used.read_as[1], ("code".to_string(), ReadAs::Text));
        let all = "SELECT concat_ws(' ', typeof(day), day, typeof(units), units, typeof(code), code) FROM orders ORDER BY _row";
        let served = site.ask(all);
        assert!(served.contains("2024-05-04 DOUBLE 2.0 VARCHAR 8"), "{served}");
        assert_ne!(site.engine.version("orders"), before);
        assert_eq!(
            site.engine.dataset("orders").unwrap().columns[2].ty,
            ColumnType::Float64
        );

        let again = Engine::open_with_uploads(&[], Some(site.dir.path())).unwrap();
        again
            .add_upload_cleaned("orders", "new.csv", Format::Csv, used)
            .unwrap();
        assert_eq!(
            again.query(all, &[], 1).unwrap(),
            site.engine.query(all, &[], 1).unwrap()
        );
        assert_eq!(again.version("orders"), site.engine.version("orders"));

        // And back again: the first copy may be waiting to be deleted.
        site.engine
            .replace_upload("orders", "old.csv", Format::Csv, &cleaning)
            .unwrap();
        assert_eq!(site.engine.version("orders"), before);
        site.engine.set_query_timeout(std::time::Duration::ZERO);
        for (since, _) in site.engine.retired.lock().unwrap().iter_mut() {
            *since -= std::time::Duration::from_secs(120);
        }
        site.engine.reload_changed();
        site.engine.set_query_timeout(DEFAULT_QUERY_TIMEOUT);
        assert_eq!(site.ask("SELECT units FROM orders"), "10");
    }
}
