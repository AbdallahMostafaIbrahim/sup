//! Checks a call's arguments against its tool's JSON Schema. It covers the
//! keywords the catalog uses: type, enum, required, properties,
//! additionalProperties false, minimum, maximum, maxLength, minLength,
//! items, minItems and maxItems.

use serde_json::Value;

/// `Err` names the first problem, such as `chats[1]: expected a string`.
pub fn check(schema: &Value, value: &Value) -> Result<(), String> {
    at(schema, value, "")
}

fn at(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let fail = |what: String| {
        Err(if path.is_empty() {
            what
        } else {
            format!("{path}: {what}")
        })
    };
    if let Some(kind) = schema["type"].as_str() {
        let ok = match kind {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64(),
            "number" => value.is_number(),
            _ => true,
        };
        if !ok {
            let article = if matches!(kind, "object" | "array" | "integer") {
                "an"
            } else {
                "a"
            };
            return fail(format!("expected {article} {kind}"));
        }
    }
    if let Some(allowed) = schema["enum"].as_array()
        && !allowed.contains(value)
    {
        let names: Vec<String> = allowed.iter().map(Value::to_string).collect();
        return fail(format!("use one of {}", names.join(", ")));
    }
    if let Some(n) = value.as_f64() {
        if let Some(min) = schema["minimum"].as_f64()
            && n < min
        {
            return fail(format!("must be at least {min}"));
        }
        if let Some(max) = schema["maximum"].as_f64()
            && n > max
        {
            return fail(format!("must be at most {max}"));
        }
    }
    if let Some(s) = value.as_str() {
        let len = s.chars().count() as u64;
        if schema["maxLength"].as_u64().is_some_and(|max| len > max) {
            return fail(format!(
                "is {len} characters long; the most is {}",
                schema["maxLength"]
            ));
        }
        if schema["minLength"].as_u64().is_some_and(|min| len < min) {
            return fail("must not be empty".into());
        }
    }
    if let Some(items) = value.as_array() {
        let len = items.len() as u64;
        if schema["maxItems"].as_u64().is_some_and(|max| len > max) {
            return fail(format!("takes at most {} items", schema["maxItems"]));
        }
        if schema["minItems"].as_u64().is_some_and(|min| len < min) {
            return fail(format!("needs at least {} items", schema["minItems"]));
        }
        for (i, item) in items.iter().enumerate() {
            at(&schema["items"], item, &format!("{path}[{i}]"))?;
        }
    }
    if let Some(map) = value.as_object() {
        let child = |key: &str| {
            if path.is_empty() {
                key.to_owned()
            } else {
                format!("{path}.{key}")
            }
        };
        for key in schema["required"].as_array().into_iter().flatten() {
            let key = key.as_str().unwrap_or_default();
            if !map.contains_key(key) {
                return fail(format!("missing required argument `{key}`"));
            }
        }
        for (key, item) in map {
            match schema["properties"].get(key) {
                Some(s) => at(s, item, &child(key))?,
                None if schema["additionalProperties"] == false => {
                    return fail(format!("unknown argument `{key}`"));
                }
                None => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arguments_match_their_schema_or_name_the_problem() {
        let s = json!({"type":"object","additionalProperties":false,"required":["a"],"properties":{
            "a":{"type":"string","minLength":1,"maxLength":3},
            "n":{"type":"integer","minimum":1,"maximum":5},
            "l":{"type":"array","minItems":1,"maxItems":2,"items":{"type":"integer"}},
            "e":{"type":"string","enum":["x","y"]}}});
        let err = |v: Value| check(&s, &v).unwrap_err();
        assert_eq!(check(&s, &json!({"a":"سلا","n":5,"l":[1],"e":"x"})), Ok(()));
        assert_eq!(err(json!([])), "expected an object");
        assert_eq!(err(json!({})), "missing required argument `a`");
        assert_eq!(err(json!({"a":""})), "a: must not be empty");
        assert_eq!(
            err(json!({"a":"abcd"})),
            "a: is 4 characters long; the most is 3"
        );
        assert_eq!(err(json!({"a":"b","n":0})), "n: must be at least 1");
        assert_eq!(err(json!({"a":"b","n":1.5})), "n: expected an integer");
        assert_eq!(
            err(json!({"a":"b","l":[1,"2"]})),
            "l[1]: expected an integer"
        );
        assert_eq!(
            err(json!({"a":"b","l":[1,2,3]})),
            "l: takes at most 2 items"
        );
        assert_eq!(err(json!({"a":"b","e":"z"})), "e: use one of \"x\", \"y\"");
        assert_eq!(err(json!({"a":"b","zz":1})), "unknown argument `zz`");
    }
}
