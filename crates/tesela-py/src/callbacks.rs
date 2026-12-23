//! Host contracts answered by Python callbacks.

use std::collections::BTreeMap;

use pyo3::prelude::*;
use tesela::Error;
use tesela::raw::{
    ActionExecutor, ActionRequest, ActionResult, AggregateQuery, AggregateResult, ApiName, Backend,
    BackendCapabilities, ExecutionContext, Key, LinkResolver, Mutation, MutationResult, Page,
    PolicyDecision, PolicyEngine, PolicyRequest, Query, Record, Value,
};

use crate::conversion::callback;

fn context_payload(context: &ExecutionContext) -> serde_json::Value {
    serde_json::json!({
        "principal": context.principal(),
        "request_id": context.request_id(),
        "approvals": context.approvals(),
        "authority": context.authority(),
        "deadline_seconds": context.remaining().map(|duration| duration.as_secs_f64()),
        "budget": {
            "calls": context.budget().backend_calls,
            "rows": context.budget().rows,
            "bytes": context.budget().bytes,
            "external_cost": context.budget().external_cost,
            "wall_time_seconds": context.budget().wall_time.map(|duration| duration.as_secs_f64()),
        },
        "cancelled": context.is_cancelled(),
    })
}

/// A backend whose operations are Python callbacks.
pub(crate) struct PythonBackend {
    pub(crate) object: Py<PyAny>,
    pub(crate) capabilities: BackendCapabilities,
    pub(crate) scan: bool,
    /// Whether Python aggregates itself; a scan is otherwise folded here.
    pub(crate) aggregates: bool,
    /// Properties holding the primary key, needed to push a keyset position down.
    pub(crate) primary_key: Vec<ApiName>,
}
impl Backend for PythonBackend {
    fn backend_type(&self) -> &str {
        "python"
    }
    fn capabilities(&self) -> BackendCapabilities {
        self.capabilities.clone()
    }
    fn search(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        query: &Query,
    ) -> Result<Page, Error> {
        let payload = serde_json::json!({"context":context_payload(context),"object_type":object,"query":query});
        if self.scan {
            let records: Vec<Record> = callback(&self.object, "scan", payload)?;
            tesela::raw::execute_residual(
                records.iter(),
                query,
                object.as_str(),
                tesela::raw::ScanOrder::Arbitrary,
            )
        } else {
            // The host returns one page of rows under the pushed-down keyset
            // filter; the cursor is derived here, never reported by Python.
            tesela::raw::native_page(object.as_str(), &self.primary_key, query, |pushdown| {
                let payload = serde_json::json!({"context":context_payload(context),"object_type":object,"query":pushdown});
                callback::<Page>(&self.object, "search", payload).map(|page| page.records)
            })
        }
    }
    fn get(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        key: &Key,
    ) -> Result<Option<Record>, Error> {
        callback(
            &self.object,
            "get",
            serde_json::json!({"context":context_payload(context),"object_type":object,"primary_key":key}),
        )
    }
    fn create(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        key: Key,
        values: BTreeMap<ApiName, Value>,
    ) -> Result<MutationResult, Error> {
        callback(
            &self.object,
            "create",
            serde_json::json!({"context":context_payload(context),"object_type":object,"primary_key":key,"values":values}),
        )
    }
    fn update(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        key: &Key,
        values: BTreeMap<ApiName, Value>,
        expected: Option<&tesela::raw::Revision>,
    ) -> Result<MutationResult, Error> {
        callback(
            &self.object,
            "update",
            serde_json::json!({"context":context_payload(context),"object_type":object,"primary_key":key,"values":values,"expected_revision":expected}),
        )
    }
    fn delete(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        key: &Key,
        expected: Option<&tesela::raw::Revision>,
    ) -> Result<MutationResult, Error> {
        callback(
            &self.object,
            "delete",
            serde_json::json!({"context":context_payload(context),"object_type":object,"primary_key":key,"expected_revision":expected}),
        )
    }
    fn upsert(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        key: Key,
        values: BTreeMap<ApiName, Value>,
        expected: Option<&tesela::raw::Revision>,
    ) -> Result<MutationResult, Error> {
        callback(
            &self.object,
            "upsert",
            serde_json::json!({"context":context_payload(context),"object_type":object,"primary_key":key,"values":values,"expected_revision":expected}),
        )
    }
    fn batch(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        primary_key: &[ApiName],
        mutations: &[Mutation],
    ) -> Result<MutationResult, Error> {
        callback(
            &self.object,
            "batch",
            serde_json::json!({"context":context_payload(context),"object_type":object,"primary_key":primary_key,"mutations":mutations}),
        )
    }
    fn aggregate(
        &self,
        context: &ExecutionContext,
        object: &ApiName,
        query: &AggregateQuery,
    ) -> Result<AggregateResult, Error> {
        if self.scan && !self.aggregates {
            let records: Vec<Record> = callback(
                &self.object,
                "scan",
                serde_json::json!({"context":context_payload(context),"object_type":object,"query":Query{filter:query.filter.clone(),..Query::default()}}),
            )?;
            return tesela::raw::aggregate_residual(records.iter(), query);
        }
        callback(
            &self.object,
            "aggregate",
            serde_json::json!({"context":context_payload(context),"object_type":object,"query":query}),
        )
    }
}

/// A link resolver written in Python.
pub(crate) struct PythonLink(pub(crate) Py<PyAny>);
impl LinkResolver for PythonLink {
    fn linked_keys(
        &self,
        context: &ExecutionContext,
        link: &ApiName,
        target: &ApiName,
        source: &Key,
    ) -> Result<Vec<Key>, Error> {
        callback(
            &self.0,
            "linked_keys",
            serde_json::json!({"context":context_payload(context),"link":link,"target":target,"source_key":source}),
        )
    }
}
/// An action handler written in Python.
pub(crate) struct PythonAction(pub(crate) Py<PyAny>);
impl ActionExecutor for PythonAction {
    fn execute(
        &self,
        context: &ExecutionContext,
        request: &ActionRequest,
    ) -> Result<ActionResult, Error> {
        callback(
            &self.0,
            "execute",
            serde_json::json!({"context":context_payload(context),"request":request}),
        )
    }
}
/// A policy function written in Python.
pub(crate) struct PythonPolicy(pub(crate) Py<PyAny>);
impl PolicyEngine for PythonPolicy {
    fn evaluate(&self, request: &PolicyRequest<'_>) -> Result<PolicyDecision, Error> {
        callback(
            &self.0,
            "evaluate",
            serde_json::json!({"request":{"context":context_payload(request.context),"operation":request.operation,"resource_kind":request.resource_kind,"resource":request.resource,"input":request.input}}),
        )
    }
}
