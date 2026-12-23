use super::*;

impl Runtime {
    /// Aggregate one object type, optionally by what its records link to.
    ///
    /// The backend answers when it can answer exactly; otherwise the records
    /// are read page by page and folded here, holding group state and, when
    /// links are followed, the linked records up to
    /// [`RuntimeBuilder::max_held_rows`].
    pub fn aggregate(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        query: AggregateQuery,
    ) -> Result<Execution<AggregateResult>, Error> {
        let started = Instant::now();
        let snapshot = self.snapshot.load_full();
        let object_type = object_type(&snapshot, object)?;
        let mut decision = self.authorize(
            context,
            Operation::Aggregate,
            ResourceKind::ObjectType,
            object,
            None,
        )?;
        ensure_approval(context, object, &decision)?;
        let mut approval_required = decision.require_approval;
        check_aggregate(object_type, &query, &decision.redactions)?;
        let filter = match (query.filter.clone(), decision.row_filter.clone()) {
            (Some(a), Some(b)) => Some(Filter::and(vec![a, b])),
            (a, b) => a.or(b),
        };
        if let Some(filter) = &decision.row_filter {
            compile_filter(object_type, filter)?;
        }
        let backend = object_backend(&snapshot, object_type)?;
        let mut effective = query;
        effective.filter = filter;
        let result = if effective.links.is_empty() {
            self.aggregate_one(context, backend.as_ref(), object_type, &effective)?
        } else {
            let access = self.plan_links(context, &snapshot, object_type, effective)?;
            approval_required |= access.approval_required;
            decision.redactions.extend(access.redactions);
            decision.redactions.sort();
            decision.redactions.dedup();
            decision.obligations.extend(access.obligations);
            self.aggregate_linked(context, &snapshot, &access.plan, access.require_pushdown)?
        };
        Ok(self.finish(
            context,
            &snapshot,
            Operation::Aggregate,
            object,
            backend.backend_type(),
            decision,
            tesela_ir::ActionEffects::read_only(),
            approval_required,
            result,
            started,
        ))
    }

    fn aggregate_one(
        &self,
        context: &ExecutionContext,
        backend: &dyn Backend,
        object: &CompiledObjectType,
        query: &AggregateQuery,
    ) -> Result<AggregateResult, Error> {
        if backend.capabilities().aggregate && !self.guards(context, object.api_name()) {
            context.charge_backend_call()?;
            return backend.aggregate(context, object.api_name(), query);
        }
        if query.require_pushdown {
            return Err(Error::unsupported(format!(
                "aggregation of '{object}' requires pushdown, which {} does not provide here",
                backend.backend_type()
            )));
        }
        let mut accumulator = tesela_backend::AggregateAccumulator::new(query);
        self.read_all(context, backend, object, query.filter.as_ref(), |records| {
            accumulator.extend(&records)
        })?;
        accumulator.finish()
    }

    /// Feed every visible record that matches `filter`, one page at a time.
    ///
    /// Primary-key order (`sort: []`) keeps the walk stable and the limit is
    /// only the page size. Records without a key cannot be paged, so they are
    /// read at once, up to the rows this runtime may hold.
    pub(super) fn read_all(
        &self,
        context: &ExecutionContext,
        backend: &dyn Backend,
        object: &CompiledObjectType,
        filter: Option<&Filter>,
        mut consume: impl FnMut(Vec<Record>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let guarded = self.guards(context, object.api_name());
        let limit = if object.primary_key().is_empty() {
            i32::try_from(self.max_held_rows).unwrap_or(i32::MAX)
        } else {
            page_limit(None, self.max_query_limit)?
        };
        let mut query = Query {
            filter: filter.cloned(),
            limit: Some(limit),
            ..Query::default()
        };
        let mut walk = CursorWalk::default();
        loop {
            context.charge_backend_call()?;
            let page = backend.search(context, object.api_name(), &query)?;
            if page.truncated {
                return Err(Error::unsupported(format!(
                    "'{object}' has more than {limit} matching records and no primary key to page \
                     them by; narrow the filter, or bind it to a backend that aggregates itself"
                )));
            }
            walk.advance(page.records.is_empty(), page.next_cursor.as_ref())?;
            let records = if guarded {
                self.admit(context, object.api_name(), page.records)?
            } else {
                page.records
            };
            context.charge_rows(records.len() as u64)?;
            charge_bytes_with(context, || records_bytes(&records))?;
            consume(records)?;
            query.cursor = page.next_cursor;
            if query.cursor.is_none() {
                return Ok(());
            }
        }
    }
}
