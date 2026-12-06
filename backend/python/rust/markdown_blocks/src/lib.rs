//! Markdown to the block model `convert_markdown_to_blocks` builds.
//!
//! The parse worker still calls the Python function. This crate is the port of
//! that conversion: one string in, the blocks and groups out, without the ids
//! the Python side mints when it builds the container.

mod port;

use pyo3::prelude::*;
use pyo3::types::PyDict;

use port::convert;

#[pyfunction]
#[pyo3(signature = (markdown, caption_map=None))]
fn block_model<'py>(
    py: Python<'py>,
    markdown: &str,
    caption_map: Option<&Bound<'py, PyDict>>,
) -> PyResult<Py<PyAny>> {
    let captions = caption_map
        .map(|mapping| {
            mapping
                .iter()
                .map(|(key, value)| {
                    let key = key.extract::<String>()?;
                    let value = if value.is_none() {
                        String::new()
                    } else {
                        value.extract::<String>()?
                    };
                    Ok((key, value))
                })
                .collect::<PyResult<Vec<_>>>()
        })
        .transpose()?
        .unwrap_or_default();
    let value = convert(markdown, &captions);
    Ok(serde_json::to_string(&value)
        .map_err(|err| pyo3::exceptions::PyValueError::new_err(err.to_string()))?
        .into_pyobject(py)?
        .into_any()
        .unbind())
}

#[pymodule]
#[pyo3(name = "_native")]
fn native_module(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(block_model, m)?)?;
    Ok(())
}
