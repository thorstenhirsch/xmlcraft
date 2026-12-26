//! The packages offer XmlCraft for every kind of file it opens. The lists of the three systems live in packaging/: this holds them
//! to one list, so that a kind added to one is not forgotten on the others.

const PLIST: &str = include_str!("../../../packaging/macos/Info.plist.in");
const WXS: &str = include_str!("../../../packaging/windows/xmlcraft.wxs");
const MSI_TEST: &str = include_str!("../../../packaging/windows/test-msi.ps1");
const DESKTOP: &str = include_str!("../../../packaging/linux/io.github.thorstenhirsch.xmlcraft.desktop");

/// Each extension with the MIME type the Linux desktop file names for it.
const TYPES: &[(&str, &str)] = &[
    ("xml", "application/xml"),
    ("xsd", "application/x-xmlcraft-xsd"),
    ("xsl", "application/xslt+xml"),
    ("xslt", "application/xslt+xml"),
    ("wsdl", "application/xml"),
    ("dtd", "application/xml-dtd"),
    ("ent", "application/xml-external-parsed-entity"),
    ("mod", "application/xml-dtd"),
    ("rng", "application/x-xmlcraft-rng"),
    ("rnc", "application/relax-ng-compact-syntax"),
    ("sch", "application/x-xmlcraft-sch"),
    ("xq", "application/xquery"),
    ("xquery", "application/xquery"),
    ("json", "application/json"),
    ("jsonc", "application/x-xmlcraft-jsonc"),
    ("json5", "application/x-xmlcraft-jsonc"),
    ("jsonl", "application/x-ndjson"),
    ("ndjson", "application/x-ndjson"),
    ("yaml", "application/yaml"),
    ("yml", "application/yaml"),
    ("bson", "application/bson"),
    ("html", "text/html"),
    ("htm", "text/html"),
    ("xhtml", "application/xhtml+xml"),
];

#[test]
fn macos_offers_every_kind_of_file() {
    let declared: Vec<&str> = PLIST
        .split("<key>CFBundleTypeExtensions</key>")
        .skip(1)
        .filter_map(|rest| rest.split("</array>").next())
        .collect();
    for (ext, _) in TYPES {
        let tag = format!("<string>{ext}</string>");
        assert!(declared.iter().any(|list| list.contains(&tag)), ".{ext} is in no document type of Info.plist.in");
    }
}

#[test]
fn windows_offers_every_kind_of_file_and_the_installer_test_asks_for_it() {
    for (ext, _) in TYPES {
        for wanted in [
            format!("Key=\"Software\\Classes\\.{ext}\\OpenWithProgids\""),
            format!("Key=\"Software\\Classes\\Applications\\xmlcraft.exe\\SupportedTypes\" Name=\".{ext}\""),
            format!("Key=\"Software\\XmlCraft\\Capabilities\\FileAssociations\" Name=\".{ext}\""),
        ] {
            assert!(WXS.contains(&wanted), "xmlcraft.wxs has no {wanted}");
        }
        assert!(MSI_TEST.contains(&format!("'.{ext}'")), "test-msi.ps1 does not check .{ext}");
        // Never the default: no value is written to the extension's own key.
        assert!(!WXS.contains(&format!("Key=\"Software\\Classes\\.{ext}\" ")), ".{ext} would be taken over");
    }
}

#[test]
fn linux_offers_every_kind_of_file() {
    let named: Vec<&str> = DESKTOP.lines().find_map(|line| line.strip_prefix("MimeType=")).map(|list| list.split(';').collect()).unwrap_or_default();
    for (ext, mime) in TYPES {
        assert!(named.contains(mime), "the desktop file does not name {mime} (.{ext})");
    }
}
