//! What XmlCraft is, who made it and what it carries: the facts the About window and the `about` tool show. All of it is compiled in:
//! nothing is read at run time.

use serde_json::Value;

pub use xmlcraft_schemas::{BundledFile, FileLicence, Set as SchemaSet, sets as schema_sets};

/// The credits as `cargo xtask contributors` writes them (`docs/contributors.md`).
pub const CONTRIBUTORS_JSON: &str = include_str!("../../../contributors/contributors.json");
/// The third-party material the product carries, with its licences.
pub const NOTICE: &str = include_str!("../../../NOTICE");
/// The licence of XmlCraft itself.
pub const LICENSE: &str = env!("CARGO_PKG_LICENSE");
/// Where the source and the licence texts are.
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// Someone who contributed, as far as the credits say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contributor {
    pub login: String,
    /// The name they chose to be shown by (their own `people.toml` entry, verified by the generator).
    pub display_name: Option<String>,
    /// The name they said is theirs, shown only when the viewer asks for it.
    pub real_name: Option<String>,
    pub prs: u64,
    pub commits: u64,
    pub lines_added: u64,
    pub lines_deleted: u64,
}

/// An AI model named in the `Co-Authored-By` trailers of commits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    pub commits: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Credits {
    pub commits: u64,
    pub contributors: Vec<Contributor>,
    pub models: Vec<Model>,
}

/// The credits in `json`. Total: anything that is not what the generator writes gives fewer credits, not an error.
pub fn credits_from(json: &str) -> Credits {
    let Ok(value) = serde_json::from_str::<Value>(json) else { return Credits::default() };
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
    let rows = |key: &str| value.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    Credits {
        commits: number(&value, "commits"),
        contributors: rows("contributors")
            .iter()
            .filter_map(|c| {
                Some(Contributor {
                    login: text(c, "login")?,
                    display_name: text(c, "display_name"),
                    real_name: text(c, "real_name"),
                    prs: number(c, "prs"),
                    commits: number(c, "commits"),
                    lines_added: number(c, "lines_added"),
                    lines_deleted: number(c, "lines_deleted"),
                })
            })
            .collect(),
        models: rows("models").iter().filter_map(|m| Some(Model { name: text(m, "name")?, commits: number(m, "commits") })).collect(),
    }
}

/// The name a contributor is shown by: the display name they chose (or, when the viewer asks for them and they gave one, their real
/// name), and always their username.
pub fn shown_name(contributor: &Contributor, real_names: bool) -> String {
    let chosen = if real_names { contributor.real_name.as_ref().or(contributor.display_name.as_ref()) } else { contributor.display_name.as_ref() };
    match chosen {
        Some(name) => format!("{name} (@{})", contributor.login),
        None => format!("@{}", contributor.login),
    }
}

/// The licences the files of a set are under: the set's own first, then any that single files have instead, each once.
pub fn set_licences(set: &SchemaSet) -> Vec<FileLicence> {
    let mut all = vec![FileLicence { licence: set.licence, licence_file: set.licence_file }];
    for own in set.files.iter().filter_map(|file| file.own_licence) {
        if !all.contains(&own) {
            all.push(own);
        }
    }
    all
}

/// The text of a licence, to be read on screen: an HTML licence without its markup (the bundled file stays as it is). `None` when
/// the bundle has no such file.
pub fn licence_text(licence_file: &str) -> Option<String> {
    let text = xmlcraft_schemas::get(licence_file)?;
    let text = String::from_utf8_lossy(&text);
    let html = [".html", ".htm"].iter().any(|end| licence_file.ends_with(end));
    Some(if html { plain(&text) } else { text.into_owned() })
}

/// What is between `<main>` and `</main>` of a page that marks its main part (a licence saved from a web site carries the whole of the
/// site around it), else the page.
fn main_part(html: &str) -> &str {
    // Only ASCII letters change, so the places are the same in the lowered copy.
    let lower = html.to_ascii_lowercase();
    let Some(start) = lower.find("<main") else { return html };
    let end = lower.rfind("</main>").filter(|&end| end > start).unwrap_or(html.len());
    html.get(start..end).unwrap_or(html)
}

/// The words of an HTML page, or of its main part when it has one: no head, navigation, scripts, styles or tags, the common
/// character references read, and no more than one empty line in a row.
fn plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = main_part(html);
    // Elements whose content is not words.
    const HIDDEN: [&str; 4] = ["head", "nav", "script", "style"];
    const BLOCKS: [&str; 14] = ["br", "div", "h1", "h2", "h3", "h4", "h5", "h6", "li", "ol", "p", "table", "tr", "ul"];
    while let Some((before, after)) = rest.split_once('<') {
        out.push_str(before);
        let Some((tag, following)) = after.split_once('>') else {
            rest = "";
            break;
        };
        rest = following;
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default().to_ascii_lowercase();
        // A paragraph, heading or list item is a line of its own, wherever the source breaks its lines.
        if BLOCKS.contains(&name.as_str()) {
            out.push('\n');
        }
        if !closing && HIDDEN.contains(&name.as_str()) && !tag.ends_with('/') {
            let close = format!("</{name}");
            // Only ASCII letters change, so the places are the same in the lowered copy.
            rest = match rest.to_ascii_lowercase().find(&close) {
                Some(at) => rest.get(at..).unwrap_or_default(),
                None => "",
            };
        }
    }
    out.push_str(rest);
    let out = [("&copy;", "©"), ("&reg;", "®"), ("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&amp;", "&")]
        .iter()
        .fold(out, |text, (reference, character)| text.replace(reference, character));
    let mut lines: Vec<&str> = Vec::new();
    for line in out.lines().map(str::trim) {
        if !(line.is_empty() && lines.last().is_none_or(|last| last.is_empty())) {
            lines.push(line);
        }
    }
    lines.join("\n").trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contributor(login: &str, display: Option<&str>, real: Option<&str>) -> Contributor {
        Contributor {
            login: login.to_owned(),
            display_name: display.map(str::to_owned),
            real_name: real.map(str::to_owned),
            prs: 1,
            commits: 2,
            lines_added: 3,
            lines_deleted: 4,
        }
    }

    #[test]
    fn the_credits_are_read_from_what_the_generator_writes() {
        let json = r#"{"schema":1,"commits":135,"contributors":[
            {"login":"alice","display_name":"Al","real_name":" Alice A ","prs":3,"commits":9,"lines_added":100,"lines_deleted":7},
            {"login":"bob","display_name":null,"real_name":"","prs":0,"commits":1},
            {"display_name":"nobody has a login"}],
          "models":[{"name":"Model A","commits":5},{"commits":1}]}"#;
        let credits = credits_from(json);
        assert_eq!(credits.commits, 135);
        assert_eq!(credits.contributors.len(), 2, "a row without a username is nobody");
        assert_eq!(
            credits.contributors[0],
            Contributor {
                login: "alice".into(),
                display_name: Some("Al".into()),
                real_name: Some("Alice A".into()),
                prs: 3,
                commits: 9,
                lines_added: 100,
                lines_deleted: 7
            }
        );
        assert_eq!((credits.contributors[1].display_name.clone(), credits.contributors[1].real_name.clone()), (None, None), "empty is none");
        assert_eq!(credits.models, [Model { name: "Model A".into(), commits: 5 }]);
    }

    #[test]
    fn what_is_not_the_credits_gives_none() {
        for json in ["", "not json", "[]", "null", "{\"contributors\": 5}", "{\"contributors\": [5, null, \"x\"]}"] {
            assert_eq!(credits_from(json), Credits::default(), "{json:?}");
        }
    }

    #[test]
    fn a_person_is_shown_by_the_name_they_chose_and_always_by_their_username() {
        let c = contributor("alice", Some("Al"), Some("Alice A"));
        assert_eq!(shown_name(&c, false), "Al (@alice)");
        assert_eq!(shown_name(&c, true), "Alice A (@alice)", "real names only when the viewer asks");
        // A real name nobody gave is not made up: the display name stands in, then the username alone.
        assert_eq!(shown_name(&contributor("bob", Some("Bobby"), None), true), "Bobby (@bob)");
        assert_eq!(shown_name(&contributor("carol", None, Some("Carol C")), false), "@carol", "a real name is not shown unless asked for");
        assert_eq!(shown_name(&contributor("dave", None, None), true), "@dave");
    }

    #[test]
    fn the_credits_that_ship_are_well_formed() {
        let credits = credits_from(CONTRIBUTORS_JSON);
        assert!(credits.commits > 0 && !credits.contributors.is_empty(), "run `cargo xtask contributors --write`");
        assert!(NOTICE.contains("Third-party material"));
    }

    #[test]
    fn every_bundled_schema_set_has_files_and_a_licence_that_can_be_read() {
        assert!(!schema_sets().is_empty());
        for set in schema_sets() {
            assert!(!set.files.is_empty(), "{}", set.name);
            assert!(set.files.iter().all(|file| xmlcraft_schemas::contains(file.path)), "{}", set.name);
            assert!(!set.licence.is_empty() && !set.title.is_empty(), "{}", set.name);
            for licence in set_licences(set) {
                let text = licence_text(licence.licence_file);
                assert!(text.as_ref().is_some_and(|t| t.len() > 100 && !t.contains("<p>") && !t.contains("</")), "{}: {text:.80?}", set.name);
                // The fonts that ship draw no East Asian scripts: a character of one would be a box on a system without such a font.
                assert!(text.is_some_and(|t| t.chars().all(|c| c < '\u{2E80}')), "{}", set.name);
            }
        }
    }

    #[test]
    fn a_licence_saved_from_a_web_site_is_read_without_the_site_around_it() {
        let w3c = schema_sets().iter().find(|set| set.licence_file.ends_with(".html")).expect("the W3C licence is a page");
        let text = licence_text(w3c.licence_file).expect("read");
        assert!(text.starts_with("Software and Document license"), "{text:.200}");
        assert!(text.contains("Permission to copy, modify, and distribute") && text.contains("COPYRIGHT HOLDERS WILL NOT BE LIABLE"));
        assert!(!text.contains("Skip to content") && !text.contains("Become a member"), "{text}");
    }

    #[test]
    fn a_file_under_another_licence_brings_that_licence_with_it() {
        let w3c = schema_sets().iter().find(|set| set.name == "w3c").expect("the W3C set");
        let names: Vec<&str> = set_licences(w3c).iter().map(|l| l.licence).collect();
        assert_eq!(names, ["W3C-20150513", "W3C-19980720"]);
        let old = w3c.files.iter().find(|f| f.path == "w3c/xmlenc/xenc-schema.xsd").and_then(|f| f.own_licence).expect("its own");
        let text = licence_text(old.licence_file).expect("read");
        assert!(text.contains("SOFTWARE NOTICE AND LICENSE") && text.contains("W3C®") && !text.contains("&reg;"), "{text:.300}");
    }

    #[test]
    fn a_page_is_read_as_its_words() {
        let html = "<!DOCTYPE html><html><HEAD><title>no</title></HEAD><body>\n<style>p { }</style>\n<h1>Terms &amp; &copy;</h1>\n\n\n\n<p class=\"a\">May be <b>used</b>.</p></body></html>";
        assert_eq!(plain(html), "Terms & ©\n\nMay be used.");
        assert_eq!(plain("<p>One</p><p>Two<br>three</p>"), "One\n\nTwo\nthree");
        assert_eq!(plain("a < b"), "a", "an unclosed tag ends the text");
        assert_eq!(plain("<script/>kept"), "kept");
        assert_eq!(plain("<script>never closed"), "");
        assert_eq!(plain("<header>Site</header><MAIN><nav><a>Home</a></nav><p>Terms</p></MAIN><footer>Foot</footer>"), "Terms");
        assert_eq!(plain("<main><p>not closed</p>"), "not closed");
    }
}
