//! Small GLSL token adapter shared by native Glow and its WebGL executor. It
//! changes standard entry/builtin identifiers, never compiler-specific epilogues.

use std::collections::HashSet;

/// Identifier spans outside comments/quoted preprocessor text. Generated ES300
/// identifiers are ASCII; untouched slices retain all whitespace and directives.
fn identifiers(source: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let bytes = source.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            if bytes[i..].starts_with(b"//") {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            } else if bytes[i..].starts_with(b"/*") {
                i += 2;
                while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            } else if bytes[i] == b'"' {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                return Some((start, i));
            } else {
                i += 1;
            }
        }
        None
    })
}
/// Fresh renderer-private identifier, excluding every spelling in the input.
fn fresh(names: &HashSet<&str>, prefix: &str) -> Result<String, String> {
    for ordinal in 0..=u32::MAX {
        let name = format!("{prefix}_{ordinal}");
        if !names.contains(name.as_str()) {
            return Ok(name);
        }
    }
    Err("renderer shader identifier space exhausted".into())
}
/// Presentation restores Y after standard main returns. Offscreen preserves the
/// compiler's (x,-y,2z-w,w) convention, without inspecting its generated spelling.
pub(super) fn vertex(source: &str, offscreen: bool) -> Result<String, String> {
    if offscreen {
        return Ok(source.into());
    }
    let mut names = HashSet::new();
    let mut entries = Vec::new();
    for (start, end) in identifiers(source) {
        let token = &source[start..end];
        names.insert(token);
        if token == "main" {
            entries.push((start, end));
        }
    }
    if entries.is_empty() {
        return Err("compiled GLSL must expose standard main".into());
    }
    let entry = fresh(&names, "nc_vertex_entry")?;
    let mut result = String::with_capacity(source.len());
    let mut first = 0;
    for (start, end) in entries {
        result.push_str(&source[first..start]);
        result.push_str(&entry);
        first = end;
    }
    result.push_str(&source[first..]);
    result.push_str(&format!("\nvoid main() {{ {entry}(); gl_Position.y = -gl_Position.y; }}\n"));
    Ok(result)
}
/// Finds the first declaration after whitespace, comments and preprocessor lines.
/// Uniforms use explicit highp, so no default precision declaration is required.
fn declarations_start(source: &str) -> usize {
    let bytes = source.as_bytes();
    let mut i = 0;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if i < bytes.len() && bytes[i] == b'#' {
            // Inject outside conditional preambles: a declaration inside #if 0
            // must not hide the private uniform from the active entry point.
            let directive = source[i + 1..].trim_start();
            if directive.starts_with("if") {
                return i;
            }
            loop {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                let continued = i > 0 && bytes[i - 1] == b'\\';
                if i < bytes.len() {
                    i += 1;
                }
                if !continued || i == bytes.len() {
                    break;
                }
            }
        } else {
            return i;
        }
    }
}

/// Tests whether an identifier is followed by a call, allowing intervening whitespace/comments.
fn is_call(source: &str, mut end: usize) -> bool {
    let bytes = source.as_bytes();
    loop {
        while end < bytes.len() && bytes[end].is_ascii_whitespace() {
            end += 1;
        }
        if bytes[end..].starts_with(b"//") {
            while end < bytes.len() && bytes[end] != b'\n' {
                end += 1;
            }
        } else if bytes[end..].starts_with(b"/*") {
            end += 2;
            while end < bytes.len() && !bytes[end..].starts_with(b"*/") {
                end += 1;
            }
            end = (end + 2).min(bytes.len());
        } else {
            return bytes.get(end) == Some(&b'(');
        }
    }
}

/// Normalizes window Y position and signed differential axes independently.
/// Canonical fragment Y increases downwards. Raw window GL derivatives have the opposite
/// axis, even when a shader uses only interpolated values and never reads gl_FragCoord.
/// Discover edits only in original tokens. Each builtin has its own private prefix,
/// so fresh helper names cannot collide with one another. The shared ES300 writer
/// emits dFdy. Keep fine/coarse for providers that retain those spellings.
pub(super) fn fragment(source: &str, offscreen: bool) -> Result<(String, Option<String>), String> {
    if offscreen {
        // GL point coordinates always start at the native upper left.
        // Offscreen row zero is the native bottom row in our storage.
        #[cfg(feature = "extended-rendering")]
        if source.contains("gl_PointCoord") {
            let mut result = String::with_capacity(source.len());
            let mut first = 0;
            for (start, end) in identifiers(source) {
                if &source[start..end] == "gl_PointCoord" {
                    result.push_str(&source[first..start]);
                    result.push_str("vec2(gl_PointCoord.x, 1.0 - gl_PointCoord.y)");
                    first = end;
                }
            }
            result.push_str(&source[first..]);
            return Ok((result, None));
        }
        return Ok((source.into(), None));
    }
    let mut names = HashSet::new();
    let mut edits = Vec::new();
    for (start, end) in identifiers(source) {
        let word = &source[start..end];
        names.insert(word);
        match word {
            "gl_FragCoord" => edits.push((start, end)),
            "dFdy" | "dFdyFine" | "dFdyCoarse" if is_call(source, end) => edits.push((start, end)),
            _ => {}
        }
    }
    if edits.is_empty() {
        return Ok((source.into(), None));
    }

    // At most four substitutions. Emit each declaration exactly once. Keep
    // original offsets even for edits in macros before the declaration point.
    let position = declarations_start(source);
    let mut height = None;
    let mut declarations = String::new();
    let mut replacements: Vec<(&str, String)> = Vec::new();
    let mut result = String::with_capacity(source.len());
    let mut first = 0;
    let mut insertion = position;
    for (start, end) in edits {
        let token = &source[start..end];
        let replacement = if let Some((_, text)) = replacements.iter().find(|(word, _)| *word == token) {
            text
        } else {
            let text = if token == "gl_FragCoord" {
                let name = fresh(&names, "nc_target_height")?;
                declarations.push_str(&format!("uniform highp float {name};\n"));
                let expression = format!("vec4(gl_FragCoord.x, {name} - gl_FragCoord.y, gl_FragCoord.zw)");
                height = Some(name);
                expression
            } else {
                let helper = fresh(&names, &format!("nc_window_{token}"))?;
                for ty in ["float", "vec2", "vec3", "vec4"] {
                    declarations.push_str(&format!("highp {ty} {helper}(highp {ty} value) {{ return -{token}(value); }}\n"));
                }
                helper
            };
            replacements.push((token, text));
            &replacements.last().unwrap().1
        };
        result.push_str(&source[first..start]);
        result.push_str(replacement);
        first = end;
        if end <= position {
            insertion = result.len() + (position - end);
        }
    }
    result.push_str(&source[first..]);
    result.insert_str(insertion, &declarations);
    Ok((result, height))
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Macro edits change the byte offset of declarations. Quotes, comments
    /// and identifier substrings cannot reserve or trigger a substitution.
    #[test]
    fn mixed_edits_keep_original_directive_boundaries() {
        let source = "#version 300 es\n#define DY(x) dFdy(x)\n#define TEXT \"gl_FragCoord nc_window_dFdy_0\"\nprecision highp float;\nvoid main(){vec4 x=dFdy(gl_FragCoord)+dFdyFine(gl_FragCoord);}";
        let (adapted, height) = fragment(source, false).unwrap();
        assert!(adapted.starts_with("#version 300 es\n#define DY(x) nc_window_dFdy_0(x)\n#define TEXT \"gl_FragCoord nc_window_dFdy_0\"\nhighp float"));
        assert_eq!(adapted.matches("return -dFdy(value)").count(), 4);
        assert_eq!(adapted.matches("return -dFdyFine(value)").count(), 4);
        assert_eq!(adapted.matches("uniform highp float").count(), 1);
        assert_eq!(adapted.matches(&format!("{} - gl_FragCoord.y", height.unwrap())).count(), 2);
        let plain = "// gl_FragCoord dFdy(x)\nvoid main(){}";
        assert_eq!(fragment(plain, false).unwrap(), (plain.into(), None));
    }

    /// Signed derivatives require normalization without fragment position; comments and names stay intact.
    #[test]
    fn varying_only_derivatives_use_fresh_nonrecursive_overloads() {
        let source = "#version 300 es\n// dFdy(x)\nprecision highp float;\nfloat nc_window_dFdy_0(float x){return x;}\nin vec2 p;out vec4 color;void main(){float my_dFdy=1.;color=vec4(dFdy /* gap */ (p),my_dFdy,1.);}";
        let (adapted, height) = fragment(source, false).unwrap();
        assert_eq!(height, None);
        assert!(adapted.contains("nc_window_dFdy_1 /* gap */ (p)"));
        assert_eq!(adapted.matches("return -dFdy(value)").count(), 4);
        assert!(adapted.contains("// dFdy(x)"));
        assert!(adapted.contains("float my_dFdy=1."));
        assert_eq!(fragment(source, true).unwrap(), (source.into(), None));
        for builtin in ["dFdyFine", "dFdyCoarse"] {
            let source = format!("#version 310 es\nvoid main(){{{builtin}(vec2(1.));}}");
            let (adapted, _) = fragment(&source, false).unwrap();
            assert_eq!(adapted.matches(&format!("return -{builtin}(value)")).count(), 4);
        }
    }

    /// Explicit precision and a standard-main prototype are valid compiler outputs.
    #[test]
    fn accepts_explicit_precision_and_entry_prototype() {
        let source =
            "#version 300 es\n#if 0\nprecision highp float;\n#endif\nlayout(location=0) out highp vec4 color;\nvoid main();\nvoid main(){color=gl_FragCoord;}";
        let (fragment, height) = fragment(source, false).unwrap();
        assert!(height.is_some());
        assert!(fragment.starts_with("#version 300 es\nuniform highp float"));
        let source = "#version 300 es\nvoid main();\nvoid main(){gl_Position=vec4(0.,0.,0.,1.);}";
        assert!(vertex(source, false).unwrap().contains("nc_vertex_entry_0(); gl_Position.y"));
    }

    /// Whitespace, comments, private-name collisions and identifier substrings are independent of Naga spelling.
    #[test]
    fn adapts_standard_tokens_and_preserves_comments() {
        let source = "#version 300 es\n// main gl_FragCoord\nprecision\n highp float;\nvoid /* gap */ main ( void ) { float nc_vertex_entry_0=0.; gl_Position=vec4(0.,.75,.25,1.); }";
        let result = vertex(source, false).unwrap();
        assert!(result.contains("void /* gap */ nc_vertex_entry_1 ( void )"));
        assert!(result.contains("// main gl_FragCoord"));
        assert!(result.contains("nc_vertex_entry_1(); gl_Position.y = -gl_Position.y;"));
        assert_eq!(vertex(source, true).unwrap(), source);
        let source =
            "#version 300 es\n/* gl_FragCoord */\nprecision\n highp float;\nvoid main(){ float nc_target_height_0=1.; vec4 gl_FragCoord_backup=gl_FragCoord; }";
        let (result, name) = fragment(source, false).unwrap();
        assert_eq!(name.as_deref(), Some("nc_target_height_1"));
        assert!(result.contains("/* gl_FragCoord */"));
        assert!(result.contains("gl_FragCoord_backup=vec4(gl_FragCoord.x, nc_target_height_1 - gl_FragCoord.y, gl_FragCoord.zw)"));
    }
}
