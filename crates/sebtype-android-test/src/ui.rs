use crate::adb::{Error, Result};

/// Axis-aligned pixel rectangle from Android `uiautomator` `bounds="[l,t][r,b]"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    /// Parses `[x1,y1][x2,y2]` (supporting optional leading `-` on coordinates).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let rest = s.strip_prefix('[')?;
        let (first, rest) = rest.split_once("][")?;
        let second = rest.strip_suffix(']')?;
        let (l, t) = first.split_once(',')?;
        let (r, b) = second.split_once(',')?;
        Some(Self {
            left: l.parse().ok()?,
            top: t.parse().ok()?,
            right: r.parse().ok()?,
            bottom: b.parse().ok()?,
        })
    }

    pub fn center_x(&self) -> i32 {
        (self.left + self.right) / 2
    }

    pub fn center_y(&self) -> i32 {
        (self.top + self.bottom) / 2
    }

    pub fn center(&self) -> (i32, i32) {
        (self.center_x(), self.center_y())
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// One `<node ...>` entry from an Android `uiautomator dump` hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiNode {
    pub text: String,
    pub content_desc: String,
    pub resource_id: String,
    pub class: String,
    pub package: String,
    pub bounds: Option<Bounds>,
    pub clickable: bool,
    pub checkable: bool,
    pub checked: bool,
    pub enabled: bool,
}

impl UiNode {
    /// Returns `text` when non-empty, otherwise `content_desc`.
    pub fn label(&self) -> &str {
        if !self.text.is_empty() {
            &self.text
        } else {
            &self.content_desc
        }
    }

    pub fn center(&self) -> Option<(i32, i32)> {
        self.bounds.map(|b| b.center())
    }

    pub fn synthetic_key(label: String, x: i32, y: i32, top: i32) -> Self {
        Self {
            text: label,
            content_desc: String::new(),
            resource_id: String::new(),
            class: "key".to_string(),
            package: String::new(),
            bounds: Some(Bounds {
                left: x,
                top,
                right: x,
                bottom: y * 2 - top,
            }),
            clickable: true,
            checkable: false,
            checked: false,
            enabled: true,
        }
    }
}

/// Unescapes standard XML entities and numeric character references (`&#10;`, `&#x1F600;`).
pub fn unescape_xml(input: &str) -> Result<String> {
    if !input.contains('&') {
        return Ok(input.to_string());
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let semi = after
            .find(';')
            .ok_or_else(|| Error::fail(format!("unterminated XML entity in {input:?}")))?;
        let entity = &after[..semi];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with('#') => {
                let code = if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16)
                } else {
                    entity[1..].parse::<u32>()
                }
                .map_err(|_| Error::fail(format!("invalid numeric XML entity &{entity};")))?;
                let ch = char::from_u32(code)
                    .ok_or_else(|| Error::fail(format!("invalid Unicode code point {code} in XML entity")))?;
                out.push(ch);
            }
            _ => {
                return Err(Error::fail(format!("unknown XML entity &{entity};")));
            }
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Minimal, strict XML parser tailored to Android `uiautomator dump` output.
///
/// Skips any leading status text before the first `<` (such as `UI hierchary dumped to: ...`),
/// ignores XML declarations (`<?xml ...?>`), comments (`<!-- ... -->`), and returns every `<node>`
/// element in depth-first pre-order.
pub fn parse_uiautomator_xml(raw: &str) -> Result<Vec<UiNode>> {
    let start = raw
        .find('<')
        .ok_or_else(|| Error::fail("uiautomator XML has no '<' root tag"))?;
    let bytes = &raw.as_bytes()[start..];
    let s = &raw[start..];
    let len = bytes.len();
    let mut i = 0usize;
    let mut stack: Vec<String> = Vec::new();
    let mut nodes: Vec<UiNode> = Vec::new();
    let mut saw_root = false;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if i + 1 >= len {
            return Err(Error::fail("truncated '<' in XML"));
        }

        // XML declaration / processing instruction: <? ... ?>
        if bytes[i + 1] == b'?' {
            let end = s[i + 2..]
                .find("?>")
                .ok_or_else(|| Error::fail("unterminated processing instruction in XML"))?;
            i = i + 2 + end + 2;
            continue;
        }

        // Comment or CDATA or DOCTYPE
        if bytes[i + 1] == b'!' {
            if s[i..].starts_with("<!--") {
                let end = s[i + 4..]
                    .find("-->")
                    .ok_or_else(|| Error::fail("unterminated comment in XML"))?;
                i = i + 4 + end + 3;
                continue;
            }
            if s[i..].starts_with("<![CDATA[") {
                let end = s[i + 9..]
                    .find("]]>")
                    .ok_or_else(|| Error::fail("unterminated CDATA in XML"))?;
                i = i + 9 + end + 3;
                continue;
            }
            let end = s[i + 2..]
                .find('>')
                .ok_or_else(|| Error::fail("unterminated declaration in XML"))?;
            i = i + 2 + end + 1;
            continue;
        }

        // Closing tag: </name>
        if bytes[i + 1] == b'/' {
            i += 2;
            let name_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            let close_name = &s[name_start..i];
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len || bytes[i] != b'>' {
                return Err(Error::fail(format!("malformed closing tag </{close_name}")));
            }
            i += 1;
            match stack.pop() {
                Some(open_name) if open_name == close_name => {}
                Some(open_name) => {
                    return Err(Error::fail(format!(
                        "mismatched XML tags: <{open_name}> closed by </{close_name}>"
                    )));
                }
                None => {
                    return Err(Error::fail(format!(
                        "unexpected closing XML tag </{close_name}>"
                    )));
                }
            }
            continue;
        }

        // Opening or self-closing tag: <name attr="val" ...> or <name .../>
        i += 1;
        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let tag_name = &s[name_start..i];
        if tag_name.is_empty() {
            return Err(Error::fail("empty XML tag name"));
        }
        saw_root = true;

        let is_node = tag_name == "node";
        let mut node = if is_node {
            Some(UiNode {
                text: String::new(),
                content_desc: String::new(),
                resource_id: String::new(),
                class: String::new(),
                package: String::new(),
                bounds: None,
                clickable: false,
                checkable: false,
                checked: false,
                enabled: false,
            })
        } else {
            None
        };

        let self_closing;
        loop {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len {
                return Err(Error::fail(format!("unterminated XML tag <{tag_name}")));
            }
            if bytes[i] == b'>' {
                self_closing = false;
                i += 1;
                break;
            }
            if bytes[i] == b'/' {
                if i + 1 >= len || bytes[i + 1] != b'>' {
                    return Err(Error::fail(format!("malformed self-closing tag <{tag_name}")));
                }
                self_closing = true;
                i += 2;
                break;
            }

            // Parse attribute name
            let attr_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            let attr_name = &s[attr_start..i];
            if attr_name.is_empty() {
                return Err(Error::fail(format!("empty attribute name in <{tag_name}>")));
            }
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len || bytes[i] != b'=' {
                return Err(Error::fail(format!(
                    "expected '=' after attribute {attr_name} in <{tag_name}>"
                )));
            }
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len || (bytes[i] != b'"' && bytes[i] != b'\'') {
                return Err(Error::fail(format!(
                    "expected quoted value for attribute {attr_name} in <{tag_name}>"
                )));
            }
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < len && bytes[i] != quote {
                i += 1;
            }
            if i >= len {
                return Err(Error::fail(format!(
                    "unterminated attribute value for {attr_name} in <{tag_name}>"
                )));
            }
            let raw_val = &s[val_start..i];
            i += 1;

            if let Some(ref mut n) = node {
                match attr_name {
                    "text" => n.text = unescape_xml(raw_val)?,
                    "content-desc" => n.content_desc = unescape_xml(raw_val)?,
                    "resource-id" => n.resource_id = unescape_xml(raw_val)?,
                    "class" => n.class = unescape_xml(raw_val)?,
                    "package" => n.package = unescape_xml(raw_val)?,
                    "bounds" => n.bounds = Bounds::parse(raw_val),
                    "clickable" => n.clickable = raw_val == "true",
                    "checkable" => n.checkable = raw_val == "true",
                    "checked" => n.checked = raw_val == "true",
                    "enabled" => n.enabled = raw_val == "true",
                    _ => {}
                }
            }
        }

        if let Some(n) = node {
            nodes.push(n);
        }
        if !self_closing {
            stack.push(tag_name.to_string());
        }
    }

    if !saw_root {
        return Err(Error::fail("uiautomator XML had no root element"));
    }
    if let Some(unclosed) = stack.last() {
        return Err(Error::fail(format!("unclosed XML tag <{unclosed}>")));
    }

    Ok(nodes)
}

/// Finds the first node whose label matches any string in `labels`.
pub fn find_by_label<'a>(nodes: &'a [UiNode], labels: &[&str]) -> Option<&'a UiNode> {
    nodes.iter().find(|n| labels.contains(&n.label()))
}

/// Finds all nodes whose label or resource-id matches any string in `targets`.
pub fn find_by_label_or_rid<'a>(nodes: &'a [UiNode], targets: &[&str]) -> Vec<&'a UiNode> {
    nodes
        .iter()
        .filter(|n| targets.contains(&n.label()) || targets.contains(&n.resource_id.as_str()))
        .collect()
}

/// Finds the first node with `resource_id == rid`.
pub fn find_by_resource_id<'a>(nodes: &'a [UiNode], rid: &str) -> Option<&'a UiNode> {
    nodes.iter().find(|n| n.resource_id == rid)
}

/// Returns the text/label of the first `android.widget.EditText` node, or `""`.
pub fn edit_text(nodes: &[UiNode]) -> String {
    nodes
        .iter()
        .find(|n| n.class == "android.widget.EditText")
        .map(|n| n.label().to_string())
        .unwrap_or_default()
}

/// Matches a settings row title: exact match or followed by `.`, `,`, or `\n`.
pub fn matches_settings_row(node_label: &str, title: &str) -> bool {
    if node_label == title {
        return true;
    }
    if let Some(rest) = node_label.strip_prefix(title) {
        return rest.starts_with('.') || rest.starts_with(',') || rest.starts_with('\n');
    }
    false
}

/// Finds a settings row node by title.
pub fn find_settings_row<'a>(nodes: &'a [UiNode], title: &str) -> Option<&'a UiNode> {
    nodes
        .iter()
        .find(|n| matches_settings_row(n.label(), title))
}

/// Returns whether the checkable switch/box on the same horizontal band as `title` is checked.
pub fn is_row_checked(nodes: &[UiNode], title: &str) -> Option<bool> {
    for n in nodes {
        if matches_settings_row(n.label(), title) {
            if let Some(nb) = n.bounds {
                let y = nb.center_y();
                for m in nodes {
                    if m.checkable {
                        if let Some(mb) = m.bounds {
                            if mb.top <= y && y <= mb.bottom {
                                return Some(m.checked);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}
