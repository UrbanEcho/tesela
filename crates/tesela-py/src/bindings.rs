use pyo3::prelude::*;
use pyo3::types::PyDict;
use std::sync::Arc;
use tesela::raw::{
    Backend, BackendCapabilities, BindingsBuilder, MemoryBackend, PolicyEngine, Runtime, Spec,
};

use crate::TeselaError;
use crate::callbacks::{PythonAction, PythonBackend, PythonLink, PythonPolicy};
use crate::conversion::{decode, encode, name, runtime_error};

#[path = "python_context.rs"]
mod python_context;
use python_context::context_from_py;

#[pyclass]
struct NativeMemoryBackend {
    inner: Arc<MemoryBackend>,
}
#[pymethods]
impl NativeMemoryBackend {
    #[new]
    fn new() -> Self {
        Self {
            inner: MemoryBackend::new(),
        }
    }
    fn bind_link(&self, link: &str, target_property: &str) -> PyResult<()> {
        self.inner.bind_link(name(link)?, name(target_property)?);
        Ok(())
    }
}

#[pyclass]
struct NativeRuntime {
    inner: Arc<Runtime>,
}
#[pymethods]
impl NativeRuntime {
    #[new]
    #[pyo3(signature = (spec, objects, policy, links=None, actions=None, max_query_limit=1000))]
    fn new(
        spec: &Bound<'_, PyAny>,
        objects: &Bound<'_, PyDict>,
        policy: &Bound<'_, PyAny>,
        links: Option<&Bound<'_, PyDict>>,
        actions: Option<&Bound<'_, PyDict>>,
        max_query_limit: usize,
    ) -> PyResult<Self> {
        let spec: Spec = decode(spec)?;
        let mut bindings = BindingsBuilder::new();
        for (key, value) in objects {
            let object = name(&key.extract::<String>()?)?;
            let object_name = object.to_string();
            let primary_key = spec
                .object_types
                .get(object.as_str())
                .map(|declared| declared.primary_key.clone());
            let backend: Arc<dyn Backend> =
                if let Ok(memory) = value.extract::<PyRef<'_, NativeMemoryBackend>>() {
                    memory.inner.clone()
                } else {
                    let object = value.unbind();
                    let declared = Python::attach(|py| {
                        object
                            .bind(py)
                            .getattr("__tesela_capabilities__")
                            .and_then(|value| value.extract::<Vec<String>>())
                    })
                    .unwrap_or_default();
                    let has = |method: &str| {
                        declared.iter().any(|value| value == method)
                            || (declared.is_empty()
                                && Python::attach(|py| object.bind(py).hasattr(method))
                                    .unwrap_or(false))
                    };
                    let primary_key = primary_key.ok_or_else(|| {
                    pyo3::exceptions::PyValueError::new_err(format!(
                        "object '{object_name}' is bound to a backend but not declared in the spec"
                    ))
                })?;
                    Arc::new(PythonBackend {
                        primary_key,
                        capabilities: BackendCapabilities {
                            search: has("search") || has("scan"),
                            get: has("get"),
                            create: has("create"),
                            update: has("update"),
                            delete: has("delete"),
                            upsert: has("upsert"),
                            batch: has("batch"),
                            aggregate: has("aggregate") || has("scan"),
                            conditional_mutation: has("update") || has("delete") || has("upsert"),
                        },
                        scan: has("scan") && !has("search"),
                        aggregates: has("aggregate"),
                        object,
                    })
                };
            bindings.bind_object(object, backend);
        }
        if let Some(links) = links {
            for (key, value) in links {
                bindings.bind_link(
                    name(&key.extract::<String>()?)?,
                    Arc::new(PythonLink(value.unbind())),
                );
            }
        }
        if let Some(actions) = actions {
            for (key, value) in actions {
                bindings.bind_action(
                    name(&key.extract::<String>()?)?,
                    Arc::new(PythonAction(value.unbind())),
                );
            }
        }
        let policy: Arc<dyn PolicyEngine> = Arc::new(PythonPolicy(policy.clone().unbind()));
        Ok(Self {
            inner: Runtime::builder(spec, bindings.build(), policy)
                .max_query_limit(max_query_limit)
                .build()
                .map_err(runtime_error)?,
        })
    }
    fn spec(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        encode(py, &*self.inner.spec())
    }
    fn apply_spec(&self, spec: &Bound<'_, PyAny>) -> PyResult<()> {
        self.inner.apply_spec(decode(spec)?).map_err(runtime_error)
    }
    fn search(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        object: &str,
        query: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let context = context_from_py(context)?;
        encode(
            py,
            &self
                .inner
                .search(&context, &name(object)?, decode(query)?)
                .map_err(runtime_error)?,
        )
    }
    fn get(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        object: &str,
        key: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let context = context_from_py(context)?;
        encode(
            py,
            &self
                .inner
                .get(&context, &name(object)?, &decode(key)?)
                .map_err(runtime_error)?,
        )
    }
    fn lookup(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        object: &str,
        key: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let context = context_from_py(context)?;
        encode(
            py,
            &self
                .inner
                .lookup(&context, &name(object)?, &decode(key)?)
                .map_err(runtime_error)?,
        )
    }
    fn mutate(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        object: &str,
        mutation: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let context = context_from_py(context)?;
        encode(
            py,
            &self
                .inner
                .mutate(&context, &name(object)?, decode(mutation)?)
                .map_err(runtime_error)?,
        )
    }
    fn aggregate(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        object: &str,
        query: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let context = context_from_py(context)?;
        encode(
            py,
            &self
                .inner
                .aggregate(&context, &name(object)?, decode(query)?)
                .map_err(runtime_error)?,
        )
    }
    fn traverse(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        link: &str,
        query: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let context = context_from_py(context)?;
        encode(
            py,
            &self
                .inner
                .traverse(&context, &name(link)?, decode(query)?)
                .map_err(runtime_error)?,
        )
    }
    fn execute_action(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        request: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let context = context_from_py(context)?;
        encode(
            py,
            &self
                .inner
                .execute_action(&context, decode(request)?)
                .map_err(runtime_error)?,
        )
    }
    fn capabilities(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        task: &str,
    ) -> PyResult<Py<PyAny>> {
        encode(
            py,
            &self
                .inner
                .capabilities(&context_from_py(context)?, task)
                .map_err(runtime_error)?,
        )
    }
    fn invoke(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        invocation: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let invocation = decode::<tesela::raw::capability::CapabilityInvocation>(invocation)?;
        encode(
            py,
            &self
                .inner
                .invoke(&context_from_py(context)?, invocation)
                .map_err(runtime_error)?
                .output,
        )
    }
    fn explain(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        object: &str,
        query: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        encode(
            py,
            &self
                .inner
                .explain(&context_from_py(context)?, &name(object)?, &decode(query)?)
                .map_err(runtime_error)?,
        )
    }
}

#[pyfunction]
fn normalize_spec(py: Python<'_>, spec: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
    let spec: Spec = decode(spec)?;
    encode(py, &spec)
}

pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("TeselaError", module.py().get_type::<TeselaError>())?;
    module.add_class::<NativeMemoryBackend>()?;
    module.add_class::<NativeRuntime>()?;
    module.add_function(wrap_pyfunction!(normalize_spec, module)?)?;
    Ok(())
}
