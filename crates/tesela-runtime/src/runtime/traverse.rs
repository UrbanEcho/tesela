//! Traversal across independently bound source, link and target backends.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use super::*;

/// Linked keys looked up per target query. A bound on one backend call, never on
/// rows.
const LINK_CHUNK: usize = 256;

/// A record ranked by the query's total order.
struct Ranked<'a> {
    record: Record,
    sort: &'a [Sort],
}

impl PartialEq for Ranked<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Ranked<'_> {}
impl PartialOrd for Ranked<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Ranked<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_records(&self.record, &other.record, self.sort)
    }
}

/// Keeps the `keep` first records of a stream in the query's total order, so a
/// merge of unordered sub-walks holds O(keep) rows however many it sees.
struct KeysetTopK<'a> {
    keep: usize,
    sort: &'a [Sort],
    heap: BinaryHeap<Ranked<'a>>,
}

impl<'a> KeysetTopK<'a> {
    fn new(keep: usize, sort: &'a [Sort]) -> Self {
        Self {
            keep,
            sort,
            heap: BinaryHeap::new(),
        }
    }

    /// Offer a record; `false` means it ranks after everything kept.
    fn offer(&mut self, record: Record) -> bool {
        let entry = Ranked {
            record,
            sort: self.sort,
        };
        if self.heap.len() >= self.keep {
            if self.heap.peek().is_none_or(|worst| entry >= *worst) {
                return false;
            }
            self.heap.pop();
        }
        self.heap.push(entry);
        true
    }

    fn into_sorted(self) -> Vec<Record> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|entry| entry.record)
            .collect()
    }
}

/// The target records a matching rule links to one source record.
///
/// `None` means the source lacks a value the rule reads, so nothing matches.
fn linked_filter(link: &CompiledLinkType, source: &Record) -> Result<Option<Filter>, Error> {
    if !link.is_filterable() {
        return Err(Error::unsupported(format!(
            "link '{link}' has no resolver and no rule that a filter can answer"
        )));
    }
    let mut conditions = Vec::with_capacity(link.matching().len());
    for condition in link.matching() {
        let Some(value) = source
            .values
            .get(condition.from())
            .filter(|value| !value.is_null())
        else {
            return Ok(None);
        };
        conditions.push(match condition {
            LinkCondition::Near { to, tolerance, .. } => {
                let (low, high) = around(value, tolerance.amount()).ok_or_else(|| {
                    Error::validation(format!(
                        "link '{link}' measures a distance from '{}', whose value is not a number",
                        condition.from()
                    ))
                })?;
                Filter::between(to.clone(), low, high)
            }
            _ => Filter::eq(condition.to().clone(), value.clone()),
        });
    }
    Ok(Filter::all(conditions))
}

/// The inclusive range of numbers at most `tolerance` away from `value`.
///
/// Integers stay exact when the tolerance is whole.
fn around(value: &Value, tolerance: f64) -> Option<(Value, Value)> {
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if let Some(center) = value.as_i64()
        && tolerance.fract() == 0.0
        && tolerance <= EXACT
    {
        let reach = tolerance as i64;
        return Some((
            Value::integer(center.saturating_sub(reach)),
            Value::integer(center.saturating_add(reach)),
        ));
    }
    let center = value.as_f64()?;
    Some((
        Value::float(center - tolerance),
        Value::float(center + tolerance),
    ))
}

impl Runtime {
    /// Traverse across independently bound source, link, and target backends.
    ///
    /// A bound resolver returns the complete adjacency key list
    /// ([`LinkResolver::linked_keys`]), whose target rows are read in chunks.
    /// Without one, the link's matching rule becomes a single filter over the
    /// target. Either way each walk stops at the first row that ranks after the
    /// page, and the walks are merged by the shared total order. The returned
    /// cursor is scoped to the source record, link, target, filter and sort, so
    /// following it reaches every linked row exactly once.
    pub fn traverse(
        &self,
        context: &ExecutionContext,
        link_name: &ApiName,
        query: TraversalQuery,
    ) -> Result<Execution<Page>, Error> {
        let started = Instant::now();
        let snapshot = self.snapshot.load_full();
        context.check(Operation::Traverse, link_name)?;
        let link = snapshot.ontology.link_type(link_name).ok_or_else(|| {
            Error::new(
                ErrorCode::UnknownLink,
                format!("unknown link '{link_name}'"),
            )
        })?;
        let source = snapshot
            .ontology
            .object_type_by_id(link.from())
            .ok_or_else(|| Error::internal("link source missing"))?;
        let target = snapshot
            .ontology
            .object_type_by_id(link.to())
            .ok_or_else(|| Error::internal("link target missing"))?;
        let source_decision = self.authorize(
            context,
            Operation::Read,
            ResourceKind::ObjectType,
            source.api_name(),
            None,
        )?;
        ensure_approval(context, source.api_name(), &source_decision)?;
        let source_backend = object_backend(&snapshot, source)?;
        context.charge_backend_call()?;
        check_key(source, &query.source_pk)?;
        let source_filter =
            Filter::identifies(source.primary_key(), std::slice::from_ref(&query.source_pk))?;
        let source_filter = source_decision
            .row_filter
            .map_or(source_filter.clone(), |policy| {
                Filter::and(vec![source_filter, policy])
            });
        let source_page = source_backend.search(
            context,
            source.api_name(),
            &Query {
                filter: Some(source_filter),
                limit: Some(1),
                ..Query::default()
            },
        )?;
        let Some(source_record) = source_page.records.into_iter().next() else {
            return Err(Error::not_found("record", &query.source_pk));
        };
        if self.guards(context, source.api_name())
            && !self
                .policy
                .admit_record(context, source.api_name(), &source_record)?
        {
            return Err(Error::policy_denied(
                "source record is outside the permitted access scope",
            ));
        }
        let mut decision = self.authorize(
            context,
            Operation::Traverse,
            ResourceKind::LinkType,
            link_name,
            None,
        )?;
        ensure_approval(context, link_name, &decision)?;
        let target_decision = self.authorize(
            context,
            Operation::Read,
            ResourceKind::ObjectType,
            target.api_name(),
            None,
        )?;
        ensure_approval(context, target.api_name(), &target_decision)?;
        let approval_required = decision.require_approval
            || source_decision.require_approval
            || target_decision.require_approval;
        let selections = match snapshot
            .links
            .get(link.id().index())
            .and_then(Option::as_ref)
        {
            Some(resolver) => {
                let key = target.require_identity()?;
                context.charge_backend_call()?;
                resolver
                    .linked_keys(context, link_name, target.api_name(), &query.source_pk)?
                    .chunks(LINK_CHUNK)
                    .map(|chunk| Filter::identifies(key, chunk))
                    .collect::<Result<Vec<_>, _>>()?
            }
            None => linked_filter(link, &source_record)?.into_iter().collect(),
        };
        let target_backend = object_backend(&snapshot, target)?;
        decision
            .redactions
            .extend(target_decision.redactions.iter().cloned());
        check_identity_visible(target, &decision.redactions)?;
        check_filter(target, query.filter.as_ref(), &decision.redactions)?;
        check_sort(target, &query.sort, &decision.redactions)?;
        check_fields(target, query.fields.as_deref())?;
        let mut base_filter = query.filter;
        for policy in [
            decision.row_filter.clone(),
            target_decision.row_filter.clone(),
        ]
        .into_iter()
        .flatten()
        {
            compile_filter(target, &policy)?;
            base_filter = Some(base_filter.map_or(policy.clone(), |existing| {
                Filter::and(vec![existing, policy])
            }));
        }
        check_cursor(target, query.cursor.as_ref())?;
        let limit = effective_limit(query.limit.map(i64::from), self.max_query_limit)?;
        let scope = format!(
            "traverse:{}:{}:{link_name}:{}",
            source.api_name(),
            query.source_pk,
            target.api_name()
        );
        let position = query
            .cursor
            .as_ref()
            .map(|cursor| cursor.decode(&scope, base_filter.as_ref(), &query.sort))
            .transpose()?;
        let after = position
            .as_ref()
            .map(|position| position.to_filter(&query.sort, target.primary_key()))
            .transpose()?;
        // Bounded state: at most `limit + 1` rows survive, plus one sub-page.
        let guarded = self.guards(context, target.api_name());
        let keep = limit.saturating_add(1);
        let mut best = KeysetTopK::new(keep, &query.sort);
        let mut unreachable = false;
        for selection in selections {
            let mut conjunction = vec![selection];
            conjunction.extend(base_filter.clone());
            conjunction.extend(after.clone());
            let sub_query = Query {
                filter: Some(Filter::and(conjunction)),
                sort: query.sort.clone(),
                limit: Some(i32::try_from(keep).unwrap_or(i32::MAX)),
                cursor: None,
                fields: None,
            };
            // Rows arrive in the page's own order, so the first one that ranks
            // after the page ends this walk: every later row ranks after it.
            let mut sub_cursor = None;
            let mut walk = CursorWalk::default();
            'walk: loop {
                context.check(Operation::Traverse, link_name)?;
                context.charge_backend_call()?;
                let page = target_backend.search(
                    context,
                    target.api_name(),
                    &Query {
                        cursor: sub_cursor.take(),
                        ..sub_query.clone()
                    },
                )?;
                unreachable |= page.truncated;
                walk.advance(page.records.is_empty(), page.next_cursor.as_ref())?;
                let records = if guarded {
                    self.admit(context, target.api_name(), page.records)?
                } else {
                    page.records
                };
                for record in records {
                    if position
                        .as_ref()
                        .is_none_or(|position| position.is_after(&record, &query.sort))
                        && !best.offer(record)
                    {
                        break 'walk;
                    }
                }
                sub_cursor = page.next_cursor;
                if sub_cursor.is_none() {
                    break;
                }
            }
        }
        let mut records = best.into_sorted();
        let has_more = records.len() > limit;
        records.truncate(limit);
        // Charge the rows returned, as `search` does; scanned rows are not
        // charged, so following cursors never exhausts the budget early.
        context.charge_rows(records.len() as u64)?;
        let identified = !target.primary_key().is_empty();
        let next_cursor = records
            .last()
            .filter(|_| has_more && identified)
            .map(|last| Cursor::encode(&scope, base_filter.as_ref(), &query.sort, last));
        let mut page = Page {
            records,
            next_cursor,
            truncated: !identified && (has_more || unreachable),
        };
        decision.redactions.sort();
        decision.redactions.dedup();
        decision.obligations.extend(target_decision.obligations);
        redact(&mut page.records, &decision.redactions);
        charge_bytes_with(context, || records_bytes(&page.records))?;
        project_fields(
            &mut page.records,
            query.fields.as_deref(),
            target.primary_key(),
        );
        Ok(self.finish(
            context,
            &snapshot,
            Operation::Traverse,
            link_name,
            target_backend.backend_type(),
            decision,
            tesela_ir::ActionEffects::read_only(),
            approval_required,
            page,
            started,
        ))
    }
}
