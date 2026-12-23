//! Aggregation across links: authorization, planning and execution.

use tesela_backend::{LinkedAccumulator, LinkedAggregate, LinkedScope, PlannedLink};

use super::*;

/// A plan with everything the caller's policy decided about the links in it.
pub(super) struct AuthorizedPlan {
    pub(super) plan: LinkedAggregate,
    pub(super) require_pushdown: bool,
    pub(super) approval_required: bool,
    pub(super) redactions: Vec<ApiName>,
    pub(super) obligations: BTreeMap<String, Value>,
}

impl Runtime {
    /// Resolve every path into one tree of links, authorizing each link and
    /// each object it reaches as a traversal would.
    pub(super) fn plan_links(
        &self,
        context: &ExecutionContext,
        snapshot: &ExecutionSnapshot,
        object: &CompiledObjectType,
        query: AggregateQuery,
    ) -> Result<AuthorizedPlan, Error> {
        let mut authorized = AuthorizedPlan {
            plan: LinkedAggregate {
                object: object.api_name().clone(),
                filter: query.filter,
                group_by: query.group_by,
                aggregations: query.aggregations,
                links: Vec::new(),
            },
            require_pushdown: query.require_pushdown,
            approval_required: false,
            redactions: Vec::new(),
            obligations: BTreeMap::new(),
        };
        // The redactions of each planned link, for the scopes that end in it.
        let mut hidden: Vec<Vec<ApiName>> = Vec::new();
        let mut described = BTreeSet::new();
        for scope in &query.links {
            if scope.through.is_empty() {
                return Err(Error::validation("a linked scope names at least one link"));
            }
            if !described.insert(&scope.through) {
                return Err(Error::validation(format!(
                    "the path '{}' is described twice; put its filter and groups together",
                    path(scope)
                )));
            }
            let mut parent = None;
            let mut reached = object;
            for name in &scope.through {
                let link = snapshot.ontology.link_type(name).ok_or_else(|| {
                    Error::new(ErrorCode::UnknownLink, format!("unknown link '{name}'"))
                })?;
                if link.from() != reached.id() {
                    return Err(Error::validation(format!(
                        "link '{name}' does not start at '{reached}' in the path '{}'",
                        path(scope)
                    )));
                }
                reached = snapshot
                    .ontology
                    .object_type_by_id(link.to())
                    .ok_or_else(|| Error::internal("link target missing"))?;
                let known = authorized
                    .plan
                    .links
                    .iter()
                    .position(|planned| planned.parent == parent && planned.link == *name);
                let index = match known {
                    Some(index) => index,
                    None => {
                        let (planned, redactions) =
                            self.authorize_link(context, link, reached, parent, &mut authorized)?;
                        hidden.push(redactions);
                        authorized.plan.links.push(planned);
                        authorized.plan.links.len() - 1
                    }
                };
                parent = Some(index);
            }
            let index = parent.ok_or_else(|| Error::internal("a path has a last link"))?;
            check_filter(reached, scope.filter.as_ref(), &hidden[index])?;
            for key in &scope.group_by {
                check_group(reached, &key.property, &hidden[index])?;
            }
            let planned = &mut authorized.plan.links[index];
            planned.group_by.clone_from(&scope.group_by);
            if let Some(filter) = &scope.filter {
                planned.filter =
                    Filter::all(planned.filter.take().into_iter().chain([filter.clone()]));
                let mut required = Some(index);
                while let Some(index) = required {
                    authorized.plan.links[index].required = true;
                    required = authorized.plan.links[index].parent;
                }
            }
        }
        check_columns(&authorized.plan)?;
        Ok(authorized)
    }

    fn authorize_link(
        &self,
        context: &ExecutionContext,
        link: &CompiledLinkType,
        target: &CompiledObjectType,
        parent: Option<usize>,
        authorized: &mut AuthorizedPlan,
    ) -> Result<(PlannedLink, Vec<ApiName>), Error> {
        let mut filters = Vec::new();
        let mut redactions = Vec::new();
        for (operation, kind, resource) in [
            (Operation::Traverse, ResourceKind::LinkType, link.api_name()),
            (Operation::Read, ResourceKind::ObjectType, target.api_name()),
        ] {
            let decision = self.authorize(context, operation, kind, resource, None)?;
            ensure_approval(context, resource, &decision)?;
            authorized.approval_required |= decision.require_approval;
            authorized.obligations.extend(decision.obligations);
            redactions.extend(decision.redactions);
            if let Some(filter) = decision.row_filter {
                compile_filter(target, &filter)?;
                filters.push(filter);
            }
        }
        authorized.redactions.extend(redactions.iter().cloned());
        Ok((
            PlannedLink {
                link: link.api_name().clone(),
                parent,
                object: target.api_name().clone(),
                matching: link.matching().to_vec(),
                target_is_unique: link.target_is_unique(),
                filter: Filter::all(filters),
                required: false,
                group_by: Vec::new(),
            },
            redactions,
        ))
    }

    /// The backend that answers the whole plan itself, when there is one.
    ///
    /// It must hold every object type of the plan, and no record may need a
    /// check only the policy engine can do.
    pub(super) fn native_backend<'s>(
        &self,
        context: &ExecutionContext,
        snapshot: &'s ExecutionSnapshot,
        plan: &LinkedAggregate,
    ) -> Result<Option<&'s Arc<dyn Backend>>, Error> {
        let backend = object_backend(snapshot, object_type(snapshot, &plan.object)?)?;
        let mut together = !self.guards(context, &plan.object);
        for name in plan.linked_objects() {
            let other = object_backend(snapshot, object_type(snapshot, name)?)?;
            together &= Arc::ptr_eq(backend, other) && !self.guards(context, name);
        }
        Ok(Some(backend).filter(|backend| together && backend.supports_linked_aggregate(plan)))
    }

    pub(super) fn aggregate_linked(
        &self,
        context: &ExecutionContext,
        snapshot: &ExecutionSnapshot,
        plan: &LinkedAggregate,
        require_pushdown: bool,
    ) -> Result<AggregateResult, Error> {
        if let Some(backend) = self.native_backend(context, snapshot, plan)? {
            context.charge_backend_call()?;
            return backend.linked_aggregate(context, plan);
        }
        if require_pushdown {
            return Err(Error::unsupported(format!(
                "aggregation of '{}' across links requires pushdown, which no single backend \
                 provides here",
                plan.object
            )));
        }
        let mut accumulator = LinkedAccumulator::new(plan)?;
        let mut held = 0;
        for (index, link) in plan.links.iter().enumerate() {
            let object = object_type(snapshot, &link.object)?;
            let backend = object_backend(snapshot, object)?;
            let filter = link.filter.as_ref();
            self.read_all(context, backend.as_ref(), object, filter, |records| {
                held += records.len();
                if held > self.max_held_rows {
                    return Err(Error::unsupported(format!(
                        "following these links here would hold more than {} records; filter the \
                         linked objects, or bind them all to a backend that aggregates across links",
                        self.max_held_rows
                    )));
                }
                accumulator.add_linked(index, records);
                Ok(())
            })?;
        }
        let object = object_type(snapshot, &plan.object)?;
        let backend = object_backend(snapshot, object)?;
        self.read_all(
            context,
            backend.as_ref(),
            object,
            plan.filter.as_ref(),
            |records| accumulator.add(&records),
        )?;
        accumulator.finish()
    }
}

fn path(scope: &LinkedScope) -> String {
    let names: Vec<&str> = scope.through.iter().map(ApiName::as_str).collect();
    names.join(".")
}

/// Every output column, own or linked, has its own name.
fn check_columns(plan: &LinkedAggregate) -> Result<(), Error> {
    let mut columns = BTreeSet::new();
    let groups = plan.group_columns();
    let aliases = plan.aggregations.iter().map(|item| item.alias.as_str());
    match groups
        .iter()
        .map(ApiName::as_str)
        .chain(aliases)
        .find(|column| !columns.insert(column.to_string()))
    {
        None => Ok(()),
        Some(column) => Err(Error::validation(format!(
            "aggregate output names '{column}' twice"
        ))),
    }
}
