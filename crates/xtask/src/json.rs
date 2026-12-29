use std::collections::BTreeMap;
use std::iter::Peekable;
use std::str::Chars;

/// Lo justo para leer `cargo metadata` sin sumar dependencias: números, booleanos y null no se usan.
pub enum Json {
    Text(String),
    List(Vec<Json>),
    Map(BTreeMap<String, Json>),
    Other,
}

impl Json {
    pub fn parse(text: &str) -> Result<Json, String> {
        let mut chars = text.chars().peekable();
        let parsed = value(&mut chars)?;
        skip_space(&mut chars);
        match chars.next() {
            None => Ok(parsed),
            Some(c) => Err(format!("JSON: sobra '{c}' después del valor")),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Map(map) => map.get(key),
            _ => None,
        }
    }

    pub fn items(&self) -> &[Json] {
        match self {
            Json::List(items) => items,
            _ => &[],
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Json::Text(text) => Some(text),
            _ => None,
        }
    }
}

type Input<'a> = Peekable<Chars<'a>>;

fn value(chars: &mut Input) -> Result<Json, String> {
    skip_space(chars);
    match chars.next().ok_or("JSON: termina antes de tiempo")? {
        '"' => Ok(Json::Text(string(chars)?)),
        '[' => {
            let mut items = Vec::new();
            if !closes(chars, ']') {
                loop {
                    items.push(value(chars)?);
                    if !another(chars, ']')? {
                        break;
                    }
                }
            }
            Ok(Json::List(items))
        }
        '{' => {
            let mut map = BTreeMap::new();
            if !closes(chars, '}') {
                loop {
                    expect(chars, '"')?;
                    let key = string(chars)?;
                    expect(chars, ':')?;
                    map.insert(key, value(chars)?);
                    if !another(chars, '}')? {
                        break;
                    }
                }
            }
            Ok(Json::Map(map))
        }
        c if c == '-' || c.is_ascii_alphanumeric() => {
            while chars
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || "+-.".contains(*c))
            {
                chars.next();
            }
            Ok(Json::Other)
        }
        c => Err(format!("JSON: no se esperaba '{c}'")),
    }
}

fn string(chars: &mut Input) -> Result<String, String> {
    let mut text = String::new();
    loop {
        match chars.next().ok_or("JSON: cadena sin cerrar")? {
            '"' => return Ok(text),
            '\\' => text.push(match chars.next().ok_or("JSON: escape sin terminar")? {
                'b' => '\u{8}',
                'f' => '\u{c}',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => unicode(chars)?,
                c @ ('"' | '\\' | '/') => c,
                c => return Err(format!("JSON: escape desconocido \\{c}")),
            }),
            c => text.push(c),
        }
    }
}

fn unicode(chars: &mut Input) -> Result<char, String> {
    let mut units = vec![hex4(chars)?];
    if (0xD800..0xDC00).contains(&units[0]) {
        expect(chars, '\\')?;
        expect(chars, 'u')?;
        units.push(hex4(chars)?);
    }
    char::decode_utf16(units)
        .next()
        .and_then(Result::ok)
        .ok_or_else(|| "JSON: carácter UTF-16 inválido".into())
}

fn hex4(chars: &mut Input) -> Result<u16, String> {
    let digits: String = chars.by_ref().take(4).collect();
    u16::from_str_radix(&digits, 16).map_err(|_| format!("JSON: \\u{digits} inválido"))
}

fn skip_space(chars: &mut Input) {
    while chars.peek().is_some_and(char::is_ascii_whitespace) {
        chars.next();
    }
}

fn expect(chars: &mut Input, wanted: char) -> Result<(), String> {
    skip_space(chars);
    match chars.next() {
        Some(c) if c == wanted => Ok(()),
        _ => Err(format!("JSON: falta '{wanted}'")),
    }
}

fn closes(chars: &mut Input, end: char) -> bool {
    skip_space(chars);
    chars.next_if_eq(&end).is_some()
}

fn another(chars: &mut Input, end: char) -> Result<bool, String> {
    skip_space(chars);
    match chars.next() {
        Some(',') => Ok(true),
        Some(c) if c == end => Ok(false),
        _ => Err(format!("JSON: falta ',' o '{end}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nested_values_and_windows_paths() {
        let json = Json::parse(
            r#" {"a":[1,-2.5e3,true,null,{}],"b":{"ruta":"C:\\Users\\Ana O'Neil\\x","c":[]}} "#,
        )
        .unwrap();
        let path = json
            .get("b")
            .and_then(|b| b.get("ruta"))
            .and_then(Json::text);
        assert_eq!(path, Some(r"C:\Users\Ana O'Neil\x"));
        assert_eq!(json.get("a").map(|a| a.items().len()), Some(5));
    }

    #[test]
    fn decodes_escapes() {
        let json = Json::parse(r#""\u00cd\uD83D\ude00\n\t\"\/""#).unwrap();
        assert_eq!(json.text(), Some("Í😀\n\t\"/"));
    }

    #[test]
    fn rejects_broken_input() {
        for bad in [
            "",
            "{",
            "[1,",
            r#"{"a" 1}"#,
            r#""abc"#,
            "1 2",
            r#""\ud800x""#,
        ] {
            assert!(Json::parse(bad).is_err(), "{bad}");
        }
    }
}
