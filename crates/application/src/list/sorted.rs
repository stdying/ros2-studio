//! Sorted lists replaced as a whole (Node / Topic lists, spec §13.3): a service computes the
//! new rows, [`plan`] compares them with the rows the view shows and yields the few
//! removals, insertions and changes that turn one into the other, and [`apply`] runs them
//! through the list protocol in one go per frame.
//!
//! Both row sequences must be sorted by the same total order `cmp`, in which two rows
//! compare `Equal` only if they are the same entity (break ties by the entity's key). Rows of
//! the same entity whose contents differ (`!=`) become `Changed`. When the order itself
//! changes (another sort key), call [`plan`] with `reset = true`.

use std::cmp::Ordering;

use super::{run, ListChange, ListOps};

/// More runs than this in one frame are applied as a Reset (cheaper for the view than
/// many small begin/end pairs; same bound as the template's filter).
pub const MAX_RUNS: usize = 64;

/// What [`apply`] does.
#[derive(Debug, PartialEq)]
pub enum Plan<R> {
    Unchanged,
    /// Replace everything.
    Reset(Vec<R>),
    /// Applied in order; each step's rows are numbered as the list is when it runs.
    Edit(Vec<Step<R>>),
}

#[derive(Debug, PartialEq)]
pub enum Step<R> {
    Remove { first: usize, last: usize },
    Insert { first: usize, rows: Vec<R> },
    Change { first: usize, rows: Vec<R> },
}

impl<R> Plan<R> {
    /// The list changes it makes, as the view sees them.
    pub fn changes(&self) -> Vec<ListChange> {
        let range = |first: usize, n: usize| (first as u64, (first + n - 1) as u64);
        match self {
            Plan::Unchanged => Vec::new(),
            Plan::Reset(_) => vec![ListChange::Reset],
            Plan::Edit(steps) => steps
                .iter()
                .map(|step| match step {
                    Step::Remove { first, last } => ListChange::Remove { first: *first as u64, last: *last as u64 },
                    Step::Insert { first, rows } => {
                        let (first, last) = range(*first, rows.len());
                        ListChange::Insert { first, last }
                    }
                    Step::Change { first, rows } => {
                        let (first, last) = range(*first, rows.len());
                        ListChange::Changed { first, last }
                    }
                })
                .collect(),
        }
    }
}

/// Plans turning `old` into `new` (both sorted by `cmp`, see the module documentation).
pub fn plan<R: PartialEq>(old: &[R], new: Vec<R>, cmp: impl Fn(&R, &R) -> Ordering, reset: bool) -> Plan<R> {
    if reset {
        return Plan::Reset(new);
    }
    // Indices of removed rows (old numbering), inserted and changed rows (new numbering).
    let (mut removed, mut inserted, mut changed) = (Vec::new(), Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        let order = match (old.get(i), new.get(j)) {
            (Some(a), Some(b)) => cmp(a, b),
            (Some(_), None) => Ordering::Less,
            (None, _) => Ordering::Greater,
        };
        match order {
            Ordering::Less => {
                removed.push(i);
                i += 1;
            }
            Ordering::Greater => {
                inserted.push(j);
                j += 1;
            }
            Ordering::Equal => {
                if old[i] != new[j] {
                    changed.push(j);
                }
                i += 1;
                j += 1;
            }
        }
    }
    let (removed, inserted, changed) = (runs(&removed), runs(&inserted), runs(&changed));
    if removed.is_empty() && inserted.is_empty() && changed.is_empty() {
        return Plan::Unchanged;
    }
    if removed.len() + inserted.len() + changed.len() > MAX_RUNS {
        return Plan::Reset(new);
    }
    // Removals back to front keep the old numbering of the earlier ones valid; insertions
    // front to back land at their final index (everything before it is already in place);
    // changes use the final numbering.
    let mut slots: Vec<Option<R>> = new.into_iter().map(Some).collect();
    let mut take = |first: usize, last: usize| (first..=last).filter_map(|k| slots[k].take()).collect::<Vec<R>>();
    let mut steps: Vec<Step<R>> = removed.iter().rev().map(|&(first, last)| Step::Remove { first, last }).collect();
    steps.extend(inserted.iter().map(|&(first, last)| Step::Insert { first, rows: take(first, last) }));
    steps.extend(changed.iter().map(|&(first, last)| Step::Change { first, rows: take(first, last) }));
    Plan::Edit(steps)
}

/// Contiguous runs `(first, last)` of ascending indices.
fn runs(indices: &[usize]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &k in indices {
        match out.last_mut() {
            Some((_, last)) if *last + 1 == k => *last = k,
            _ => out.push((k, k)),
        }
    }
    out
}

/// Runs `plan` through the list protocol; `rows` reaches the service's row vector.
pub fn apply<S, R>(ops: &mut impl ListOps<S>, plan: Plan<R>, rows: fn(&mut S) -> &mut Vec<R>) {
    match plan {
        Plan::Unchanged => {}
        Plan::Reset(new) => {
            let mut new = Some(new);
            run(ops, ListChange::Reset, |s| {
                if let Some(new) = new.take() {
                    *rows(s) = new;
                }
            });
        }
        Plan::Edit(steps) => {
            for step in steps {
                match step {
                    Step::Remove { first, last } => {
                        run(ops, ListChange::Remove { first: first as u64, last: last as u64 }, |s| {
                            rows(s).drain(first..=last);
                        });
                    }
                    Step::Insert { first, rows: new } => {
                        let last = (first + new.len() - 1) as u64;
                        let mut new = Some(new);
                        run(ops, ListChange::Insert { first: first as u64, last }, |s| {
                            if let Some(new) = new.take() {
                                rows(s).splice(first..first, new);
                            }
                        });
                    }
                    Step::Change { first, rows: new } => {
                        let last = (first + new.len() - 1) as u64;
                        let mut new = Some(new);
                        run(ops, ListChange::Changed { first: first as u64, last }, |s| {
                            if let Some(new) = new.take() {
                                let end = first + new.len();
                                rows(s).splice(first..end, new);
                            }
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::StrictList;

    /// Rows `(key, value)` sorted by key.
    type Row = (u32, char);

    fn by_key(a: &Row, b: &Row) -> Ordering {
        a.0.cmp(&b.0)
    }

    const COUNT: fn(&Vec<Row>) -> u64 = |v| v.len() as u64;

    fn rows_of(v: &mut Vec<Row>) -> &mut Vec<Row> {
        v
    }

    /// Plans and applies `new` on a strict view of `old`; returns the view's log.
    fn update(old: Vec<Row>, new: Vec<Row>) -> Vec<String> {
        let mut list = StrictList::new(old, COUNT);
        let plan = plan(&list.svc, new.clone(), by_key, false);
        apply(&mut list, plan, rows_of);
        assert_eq!(list.svc, new);
        list.log
    }

    #[test]
    fn removals_insertions_and_changes_land_where_they_belong() {
        let old = vec![(1, 'a'), (2, 'b'), (3, 'c'), (4, 'd'), (6, 'f'), (7, 'g')];
        let new = vec![(0, 'z'), (1, 'a'), (3, 'C'), (5, 'e'), (6, 'f'), (8, 'h'), (9, 'i')];
        // Removed 2, 4, 7 (back to front), inserted 0, 5, 8..9, changed 3.
        assert_eq!(update(old, new), ["-5..5", "-3..3", "-1..1", "+0..0", "+3..3", "+5..6", "~2..2"]);
    }

    #[test]
    fn edge_cases() {
        assert_eq!(update(vec![], vec![(1, 'a'), (2, 'b')]), ["+0..1"]);
        assert_eq!(update(vec![(1, 'a'), (2, 'b')], vec![]), ["-0..1"]);
        assert!(update(vec![(1, 'a')], vec![(1, 'a')]).is_empty());
        assert_eq!(update(vec![(1, 'a'), (2, 'b'), (3, 'c')], vec![(1, 'x'), (2, 'y'), (3, 'z')]), ["~0..2"]);
        assert_eq!(update(vec![(1, 'a')], vec![(2, 'b')]), ["-0..0", "+0..0"]);
    }

    #[test]
    fn many_runs_and_reordering_reset() {
        // Every other row removed: more than MAX_RUNS runs.
        let old: Vec<Row> = (0..200).map(|k| (k, 'x')).collect();
        let new: Vec<Row> = (0..200u32).filter(|k| k.is_multiple_of(2)).map(|k| (k, 'x')).collect();
        assert_eq!(update(old.clone(), new), ["reset"]);
        // Another order: the caller asks for a Reset.
        let mut list = StrictList::new(old, COUNT);
        let reversed: Vec<Row> = (0..200).rev().map(|k| (k, 'x')).collect();
        let plan = plan(&list.svc, reversed.clone(), |a: &Row, b: &Row| b.0.cmp(&a.0), true);
        assert_eq!(plan.changes(), [ListChange::Reset]);
        apply(&mut list, plan, rows_of);
        assert_eq!((list.svc, list.log), (reversed, vec!["reset".to_owned()]));
    }

    #[test]
    fn random_updates_follow_the_protocol() {
        // A small deterministic generator: every update must reach exactly the new rows.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut current: Vec<Row> = Vec::new();
        for _ in 0..500 {
            let mut new: Vec<Row> = Vec::new();
            for k in 0..40 {
                if next(3) > 0 {
                    new.push((k, if next(4) == 0 { 'b' } else { 'a' }));
                }
            }
            update(current, new.clone());
            current = new;
        }
    }
}
