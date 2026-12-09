mod device;
mod library;
mod lyrics;
mod output;
mod player;
mod playlist;

use serde_json::Value;

/// Parameter readers shared by the `Engine` handlers.
///
/// Every handler parses the same shapes out of the request object, and the
/// missing value always means "use the default", never "error": the ones that
/// do require a key (`playlist_id`, `preset`, `path`) keep their own reader so
/// the message names the field.
fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn u64_param(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(Value::as_u64)
}

fn f64_param(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

fn bool_param(params: &Value, key: &str) -> Option<bool> {
    params.get(key).and_then(Value::as_bool)
}
