//! The parameters of a request, read the way PHP and Laravel read them.
//!
//! Clients were written against that reading, so it is kept: `parameters[]=wind&parameters[]=humidity` is a list, the last of two
//! parameters with the same name wins, values are trimmed, and a blank value counts as no value.

/// PHP stops reading after this many parameters.
const MOST: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// Given, but blank.
    Blank,
    Text(String),
    /// `name[]=…` or `name[key]=…`, with the keys in the order they came.
    List(Vec<(String, Value)>),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Params(Vec<(String, Value)>);

impl Params {
    pub fn parse(query: &str) -> Params {
        let mut params = Vec::new();

        for pair in query.split('&').filter(|pair| !pair.is_empty()).take(MOST) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let name = decode(name);
            let value = clean(&decode(value));

            if let Some((name, keys)) = path(name.trim_start_matches(' ')) {
                put(&mut params, name, &keys, value);
            }
        }

        Params(params)
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.iter().find(|(known, _)| known == name).map(|(_, value)| value)
    }

    /// The value of a parameter that is a text. Blank and missing are the same here.
    #[cfg(test)]
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(Value::Text(text)) => Some(text),
            _ => None,
        }
    }
}

/// Split `tag[a][]` into the name `tag` and the keys `a` and none. `None` when PHP would ignore the parameter.
fn path(name: &str) -> Option<(String, Vec<Option<String>>)> {
    let (base, mut rest) = match name.find('[') {
        Some(at) => (&name[..at], &name[at..]),
        None => (name, ""),
    };
    let mut base = base.replace([' ', '.'], "_");
    let mut keys = Vec::new();

    while let Some(inside) = rest.strip_prefix('[') {
        let Some(end) = inside.find(']') else {
            // A bracket that is never closed is part of the name.
            if keys.is_empty() {
                base.push('_');
                base.push_str(inside);
            }

            break;
        };

        keys.push(Some(&inside[..end]).filter(|key| !key.is_empty()).map(str::to_owned));
        rest = &inside[end + 1..];
    }

    (!base.is_empty()).then_some((base, keys))
}

fn put(items: &mut Vec<(String, Value)>, name: String, keys: &[Option<String>], value: Value) {
    let index = match items.iter().position(|(known, _)| *known == name) {
        Some(index) => index,
        None => {
            items.push((name, Value::Blank));
            items.len() - 1
        }
    };
    let slot = &mut items[index].1;

    let Some((key, deeper)) = keys.split_first() else {
        *slot = value;

        return;
    };

    if !matches!(slot, Value::List(_)) {
        *slot = Value::List(Vec::new());
    }
    let Value::List(list) = slot else {
        unreachable!("the value was made a list above")
    };

    let key = key.clone().unwrap_or_else(|| next_number(list).to_string());
    put(list, key, deeper, value);
}

/// The key PHP gives to a value that is added with `[]`: one more than the largest number used as a key.
fn next_number(list: &[(String, Value)]) -> i64 {
    list.iter()
        .filter(|(key, _)| key == "0" || !key.trim_start_matches('-').starts_with('0'))
        .filter_map(|(key, _)| key.parse::<i64>().ok())
        .max()
        .map_or(0, |largest| largest.saturating_add(1).max(0))
}

/// What Laravel did to every value before the application saw it: trim it, and count a blank one as missing.
fn clean(value: &str) -> Value {
    let trimmed = value.trim_matches(|character| {
        matches!(
            character,
            ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{feff}' | '\u{200b}' | '\u{200e}'
        )
    });

    if trimmed.is_empty() {
        Value::Blank
    } else {
        Value::Text(trimmed.to_owned())
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|byte| char::from(*byte).to_digit(16));

        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => match (hex(index + 1), hex(index + 2)) {
                (Some(high), Some(low)) => {
                    decoded.push((high * 16 + low) as u8);
                    index += 2;
                }
                _ => decoded.push(b'%'),
            },
            byte => decoded.push(byte),
        }
        index += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Value {
        Value::Text(value.to_owned())
    }

    fn list(items: &[(&str, Value)]) -> Value {
        Value::List(
            items
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect(),
        )
    }

    #[test]
    fn values_are_decoded_and_trimmed() {
        let params = Params::parse("search=%20half+life%20&sort=name");

        assert_eq!(params.text("search"), Some("half life"));
        assert_eq!(params.text("sort"), Some("name"));
        assert_eq!(params.get("page"), None);
    }

    #[test]
    fn a_blank_value_is_given_but_has_no_text() {
        let params = Params::parse("free=&search=%20%20&type");

        assert_eq!(params.get("free"), Some(&Value::Blank));
        assert_eq!(params.get("search"), Some(&Value::Blank));
        assert_eq!(params.get("type"), Some(&Value::Blank));
        assert_eq!(params.text("free"), None);
    }

    #[test]
    fn the_last_of_two_parameters_with_the_same_name_wins() {
        let params = Params::parse("tag=1&sort=name&tag=19");

        assert_eq!(params.get("tag"), Some(&text("19")));
    }

    #[test]
    fn brackets_make_lists() {
        let params = Params::parse("tag[]=1&tag[]=2&tag[7]=3&tag[]=4&tag[a]=5");

        assert_eq!(
            params.get("tag"),
            Some(&list(&[
                ("0", text("1")),
                ("1", text("2")),
                ("7", text("3")),
                ("8", text("4")),
                ("a", text("5")),
            ]))
        );
    }

    #[test]
    fn lists_can_be_inside_lists() {
        let params = Params::parse("foo[a][b]=x&foo[a][]=y&tag[0][]=1");

        assert_eq!(
            params.get("foo"),
            Some(&list(&[("a", list(&[("b", text("x")), ("0", text("y"))]))]))
        );
        assert_eq!(params.get("tag"), Some(&list(&[("0", list(&[("0", text("1"))]))])));
    }

    #[test]
    fn a_list_replaces_a_text_and_a_text_replaces_a_list() {
        assert_eq!(
            Params::parse("tag=1&tag[]=2").get("tag"),
            Some(&list(&[("0", text("2"))]))
        );
        assert_eq!(Params::parse("tag[]=2&tag=1").get("tag"), Some(&text("1")));
    }

    #[test]
    fn names_are_read_as_php_reads_them() {
        let params = Params::parse("per.page=5&%20sort=name&a[b=1&=2&c[x]y=3");

        assert_eq!(params.text("per_page"), Some("5"));
        assert_eq!(params.text("sort"), Some("name"));
        assert_eq!(params.text("a_b"), Some("1"));
        assert_eq!(params.get("c"), Some(&list(&[("x", text("3"))])));
        assert_eq!(params.0.len(), 4);
    }

    #[test]
    fn text_that_is_not_utf8_does_not_break_anything() {
        assert_eq!(Params::parse("search=%ff%zz").text("search"), Some("\u{fffd}%zz"));
    }
}
