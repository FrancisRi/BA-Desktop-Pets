use super::Result;

#[derive(Default)]
pub(super) struct Element<'a> {
    pub name: &'a str,
    pub children: Vec<Element<'a>>,
    attributes: Vec<(&'a str, String)>,
}

impl Element<'_> {
    pub(super) fn attribute(&self, name: &str) -> &str {
        self.attributes
            .iter()
            .find_map(|(key, value)| (*key == name).then_some(value.as_str()))
            .unwrap_or("")
    }
}

pub(super) fn parse(mut input: &str) -> Result<Element<'_>> {
    let mut stack = vec![Element::default()];
    while let Some((_, remaining)) = input.split_once('<') {
        input = remaining;
        if let Some(comment) = input.strip_prefix("!--") {
            input = comment.split_once("-->").ok_or("未结束的 XML 注释")?.1;
            continue;
        }
        if let Some(header) = input.strip_prefix('?') {
            input = header.split_once("?>").ok_or("未结束的 XML 声明")?.1;
            continue;
        }
        if input.starts_with('!') {
            return Err("行为 XML 仅支持内嵌元素和注释".into());
        }
        let mut quote = None;
        let end = input
            .char_indices()
            .find_map(|(offset, character)| {
                match quote {
                    Some(boundary) if character == boundary => quote = None,
                    None if matches!(character, '\'' | '"') => quote = Some(character),
                    None if character == '>' => return Some(offset),
                    _ => {}
                }
                None
            })
            .ok_or("未结束的 XML 元素")?;
        let tag = input[..end].trim();
        input = &input[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            if stack.len() <= 1 || stack.last().is_none_or(|node| node.name != name) {
                return Err(format!("行为 XML 有多余的结束标签 {name}").into());
            }
            let node = stack.pop().unwrap();
            stack.last_mut().unwrap().children.push(node);
            continue;
        }
        let open = tag.strip_suffix('/').unwrap_or(tag);
        let end = open.find(char::is_whitespace).unwrap_or(open.len());
        let name = &open[..end];
        if name.is_empty() || stack.len() >= 64 {
            return Err("行为 XML 中的元素无效".into());
        }
        let node = Element {
            name,
            children: Vec::new(),
            attributes: attributes(open[end..].trim())?,
        };
        if tag.ends_with('/') {
            stack.last_mut().unwrap().children.push(node);
        } else {
            stack.push(node);
        }
    }
    if stack.len() != 1 || stack[0].children.len() != 1 {
        return Err("行为 XML 缺少唯一的根元素".into());
    }
    Ok(stack[0].children.pop().unwrap())
}

fn attributes(mut input: &str) -> Result<Vec<(&str, String)>> {
    let mut values = Vec::new();
    while !input.is_empty() {
        let (key, rest) = input.split_once('=').ok_or("行为 XML 属性缺少值")?;
        let rest = rest.trim_start();
        let delimiter = rest
            .chars()
            .next()
            .filter(|character| matches!(character, '\'' | '"'))
            .ok_or("行为 XML 属性缺少引号")?;
        let (value, remaining) = rest[1..]
            .split_once(delimiter)
            .ok_or("行为 XML 属性缺少结束引号")?;
        let key = key.trim();
        if key.is_empty()
            || key.chars().any(char::is_whitespace)
            || values.iter().any(|(prior, _)| *prior == key)
        {
            return Err("行为 XML 属性名称无效".into());
        }
        values.push((key, unescape(value)?));
        input = remaining.trim();
    }
    Ok(values)
}

fn unescape(mut value: &str) -> Result<String> {
    let mut decoded = String::new();
    while let Some((prefix, escaped)) = value.split_once('&') {
        decoded.push_str(prefix);
        let (entity, rest) = escaped.split_once(';').ok_or("未知的 XML 转义字符")?;
        let character = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            number if number.starts_with("#x") => u32::from_str_radix(&number[2..], 16)
                .ok()
                .and_then(char::from_u32),
            number if number.starts_with('#') => {
                number[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        decoded.push(character.ok_or("未知的 XML 转义字符")?);
        value = rest;
    }
    decoded.push_str(value);
    Ok(decoded)
}
