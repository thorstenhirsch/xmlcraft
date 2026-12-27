//! The command registry: every user-facing action, by id ("everything is a command").
//!
//! Menus, keyboard shortcuts, the ⌘K palette and automation (the CLI `run`, the control channel and MCP) all go through this
//! table. A frontend implements *what* each id does. The registry says what it is called, where it appears, which key runs it,
//! and when it is enabled, so that every surface agrees.
//!
//! A command is listed here only when it works: the table is never a wish list (`parity/features.toml` is).

use crate::Session;

/// When a command can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Always.
    Nothing,
    /// A document is open.
    Document,
    /// There is something to undo.
    Undo,
    /// There is something to redo.
    Redo,
}

/// How a command appears in menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Does something once.
    Action,
    /// Switches something on or off; the menu shows a check box.
    Toggle,
    /// One of several exclusive choices; the menu shows a radio button.
    Choice,
}

/// A keyboard shortcut. `command` is ⌘ on macOS and Ctrl elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    pub command: bool,
    pub shift: bool,
    /// ⌃ on macOS (in addition to ⌘); Ctrl elsewhere.
    pub mac_ctrl: bool,
    /// ⌥ on macOS, Alt elsewhere.
    pub alt: bool,
    /// ⌃ on macOS only, nothing elsewhere: with `alt`, a shortcut that is ⌃⌥ on macOS (where ⌥ and a letter types a character in
    /// many keyboard layouts, and ⌃⌥ and a letter types none) and Alt elsewhere.
    pub ctrl_on_mac: bool,
    /// Key name: a letter, a digit, punctuation such as `,`, or a name such as `F8` or `Delete`.
    pub key: &'static str,
}

impl Shortcut {
    /// ⌘ (Ctrl elsewhere) and `key`.
    pub const fn cmd(key: &'static str) -> Self {
        Self { command: true, shift: false, mac_ctrl: false, alt: false, ctrl_on_mac: false, key }
    }

    /// ⌥⌘ (Ctrl+Alt elsewhere) and `key`.
    pub const fn cmd_alt(key: &'static str) -> Self {
        Self { command: true, shift: false, mac_ctrl: false, alt: true, ctrl_on_mac: false, key }
    }

    /// ⇧⌘ (Ctrl+Shift elsewhere) and `key`.
    pub const fn cmd_shift(key: &'static str) -> Self {
        Self { command: true, shift: true, mac_ctrl: false, alt: false, ctrl_on_mac: false, key }
    }

    /// ⌃⇧ on macOS and Ctrl+Shift elsewhere, with `key`: the shortcuts that browsers and editors give to moving a tab.
    pub const fn ctrl_shift(key: &'static str) -> Self {
        Self { command: false, shift: true, mac_ctrl: true, alt: false, ctrl_on_mac: false, key }
    }

    /// Alt and `key` on Windows and Linux, ⌃⌥ and `key` on macOS: Alt+Z for Soft Wrap, as common editors have it. On macOS ⌥ and a
    /// letter types a character in many keyboard layouts (⌥Z is ż in Polish), so the shortcut does not take ⌥ alone there.
    pub const fn alt_or_mac_ctrl_alt(key: &'static str) -> Self {
        Self { command: false, shift: false, mac_ctrl: false, alt: true, ctrl_on_mac: true, key }
    }

    /// The modifiers pressed on that platform: (Ctrl or ⌃, ⌘, Alt or ⌥, Shift). On Windows and Linux `command` is Ctrl.
    pub fn modifiers_on(&self, mac: bool) -> (bool, bool, bool, bool) {
        if mac {
            (self.mac_ctrl || self.ctrl_on_mac, self.command, self.alt, self.shift)
        } else {
            (self.command || self.mac_ctrl, false, self.alt, self.shift)
        }
    }

    /// `key` on its own (function keys).
    pub const fn key(key: &'static str) -> Self {
        Self { command: false, shift: false, mac_ctrl: false, alt: false, ctrl_on_mac: false, key }
    }

    /// ⇧ and `key` (Shift+F3).
    pub const fn shift_key(key: &'static str) -> Self {
        Self { command: false, shift: true, mac_ctrl: false, alt: false, ctrl_on_mac: false, key }
    }

    /// The key as it is written in a menu: a name such as `OpenBracket` (what egui calls it) is the character.
    fn key_label(&self) -> &'static str {
        match self.key {
            "OpenBracket" => "[",
            "CloseBracket" => "]",
            "Backslash" => "\\",
            "Slash" => "/",
            "Equals" => "=",
            "Minus" => "-",
            "Comma" => ",",
            "Period" => ".",
            "ArrowRight" | "Right" => "→",
            "ArrowLeft" | "Left" => "←",
            "Up" => "↑",
            "Down" => "↓",
            "Plus" => "+",
            "Semicolon" => ";",
            "Colon" => ":",
            "Quote" => "'",
            "Backtick" => "`",
            "Questionmark" => "?",
            "Exclamationmark" => "!",
            "Pipe" => "|",
            "OpenCurlyBracket" => "{",
            "CloseCurlyBracket" => "}",
            other => other,
        }
    }

    /// How the shortcut is written in menus: `⇧⌘S` on macOS, `Ctrl+Shift+S` elsewhere.
    pub fn label(&self, mac: bool) -> String {
        if mac {
            let mut s = String::new();
            if self.mac_ctrl || self.ctrl_on_mac {
                s.push('⌃');
            }
            if self.alt {
                s.push('⌥');
            }
            if self.shift {
                s.push('⇧');
            }
            if self.command {
                s.push('⌘');
            }
            s.push_str(self.key_label());
            s
        } else {
            let mut parts = Vec::new();
            if self.command || self.mac_ctrl {
                parts.push("Ctrl");
            }
            if self.alt {
                parts.push("Alt");
            }
            if self.shift {
                parts.push("Shift");
            }
            parts.push(self.key_label());
            parts.join("+")
        }
    }

    /// Number of modifiers pressed on that platform (`mac`: macOS), so that more specific shortcuts are matched first.
    pub fn modifier_count(&self, mac: bool) -> usize {
        let (ctrl, command, alt, shift) = self.modifiers_on(mac);
        [ctrl, command, alt, shift].into_iter().filter(|pressed| *pressed).count()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Top-level menu it appears in (one of [`MENUS`]), if any.
    pub menu: Option<&'static str>,
    pub shortcut: Option<Shortcut>,
    pub needs: Needs,
    pub kind: Kind,
    /// A separator is drawn before it in its menu.
    pub separator_before: bool,
    /// The submenu of its menu it is in, by the submenu's name; commands of one submenu follow each other.
    pub submenu: Option<&'static str>,
    /// The shortcut also works while a text field has focus.
    pub in_text: bool,
    /// Lucide icon name for palettes and toolbars.
    pub icon: &'static str,
}

const fn c(
    id: &'static str,
    label: &'static str,
    menu: Option<&'static str>,
    shortcut: Option<Shortcut>,
    needs: Needs,
    icon: &'static str,
) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut, needs, kind: Kind::Action, separator_before: false, submenu: None, in_text: true, icon }
}

/// The submenu of the sort orders other than by code point.
const SORT_BY: &str = "Sort Keys By";
/// The submenu of the split editor.
const SPLIT: &str = "Split Editor";
/// The submenu of the bookmark commands.
const BOOKMARKS: &str = "Bookmarks";
/// The submenu of the files opened lately: the window lists the files above its command.
pub const OPEN_RECENT: &str = "Open Recent";

impl CommandSpec {
    const fn toggle(mut self) -> Self {
        self.kind = Kind::Toggle;
        self
    }

    const fn choice(mut self) -> Self {
        self.kind = Kind::Choice;
        self
    }

    /// The shortcut belongs to the focused text field while one has the focus (the editor does Undo, Redo and Select All itself).
    const fn not_in_text(mut self) -> Self {
        self.in_text = false;
        self
    }

    const fn sep(mut self) -> Self {
        self.separator_before = true;
        self
    }

    const fn under(mut self, submenu: &'static str) -> Self {
        self.submenu = Some(submenu);
        self
    }
}

use Needs::Nothing;

const FILE: Option<&str> = Some("File");
const EDIT: Option<&str> = Some("Edit");
const DOCUMENT: Option<&str> = Some("Document");
const SCHEMA: Option<&str> = Some("Schema");
const TOOLS: Option<&str> = Some("Tools");
const VIEW: Option<&str> = Some("View");
const HELP: Option<&str> = Some("Help");

/// The top-level menus, in order.
pub const MENUS: &[&str] = &["File", "Edit", "Document", "Schema", "Tools", "View", "Help"];

/// Every command, in menu order.
pub const COMMANDS: &[CommandSpec] = &[
    c("file.new", "New", FILE, Some(Shortcut::cmd("N")), Nothing, "file-plus"),
    c("file.new_from_template", "New from Template…", FILE, Some(Shortcut::cmd_shift("N")), Nothing, "file-plus"),
    c("file.open", "Open…", FILE, Some(Shortcut::cmd("O")), Nothing, "folder-open"),
    c("file.clear_recent", "Clear Recent Files", FILE, None, Nothing, "trash-2").under(OPEN_RECENT),
    c("file.open_folder", "Open Folder…", FILE, Some(Shortcut::cmd_alt("O")), Nothing, "folder-open"),
    c("file.close_folder", "Close Folder", FILE, None, Nothing, "folder"),
    c("file.save", "Save", FILE, Some(Shortcut::cmd("S")), Needs::Document, "save").sep(),
    c("file.save_as", "Save As…", FILE, Some(Shortcut::cmd_shift("S")), Needs::Document, "save"),
    c("file.revert", "Revert", FILE, None, Needs::Document, "file-text"),
    c("file.close", "Close", FILE, Some(Shortcut::cmd("W")), Needs::Document, "x").sep(),
    c("file.quit", "Quit", FILE, Some(Shortcut::cmd("Q")), Nothing, "x"),
    c("edit.undo", "Undo", EDIT, Some(Shortcut::cmd("Z")), Needs::Undo, "undo-2").not_in_text(),
    c("edit.redo", "Redo", EDIT, Some(Shortcut::cmd_shift("Z")), Needs::Redo, "redo-2").not_in_text(),
    c("edit.cut", "Cut", EDIT, Some(Shortcut::cmd("X")), Needs::Document, "scissors").sep().not_in_text(),
    c("edit.copy", "Copy", EDIT, Some(Shortcut::cmd("C")), Needs::Document, "copy").not_in_text(),
    c("edit.paste", "Paste", EDIT, Some(Shortcut::cmd("V")), Needs::Document, "clipboard-paste").not_in_text(),
    c("edit.select_all", "Select All", EDIT, Some(Shortcut::cmd("A")), Needs::Document, "align-left").not_in_text(),
    c("edit.find", "Find…", EDIT, Some(Shortcut::cmd("F")), Needs::Document, "search").sep(),
    c("edit.replace", "Replace…", EDIT, Some(Shortcut::cmd_shift("H")), Needs::Document, "replace"),
    c("edit.find_next", "Find Next", EDIT, Some(Shortcut::key("F3")), Needs::Document, "chevron-down"),
    c("edit.find_previous", "Find Previous", EDIT, Some(Shortcut::shift_key("F3")), Needs::Document, "chevron-up"),
    c("edit.select_next_occurrence", "Select Next Occurrence", EDIT, Some(Shortcut::cmd("D")), Needs::Document, "plus").sep(),
    c("edit.select_all_occurrences", "Select All Occurrences", EDIT, Some(Shortcut::cmd_shift("L")), Needs::Document, "plus"),
    c("edit.go_to_line", "Go to Line…", EDIT, Some(Shortcut::cmd("G")), Needs::Document, "align-left").sep(),
    c("edit.go_to_matching_tag", "Go to Matching Tag", EDIT, Some(Shortcut::cmd_shift("Backslash")), Needs::Document, "code-xml"),
    c("edit.toggle_bookmark", "Toggle Bookmark", EDIT, Some(Shortcut::cmd("F2")), Needs::Document, "pin").under(BOOKMARKS),
    c("edit.next_bookmark", "Next Bookmark", EDIT, Some(Shortcut::shift_key("F2")), Needs::Document, "chevron-down").under(BOOKMARKS),
    c("edit.previous_bookmark", "Previous Bookmark", EDIT, Some(Shortcut::cmd_shift("F2")), Needs::Document, "chevron-up").under(BOOKMARKS),
    c("edit.bookmarks", "Show Bookmarks…", EDIT, Some(Shortcut::cmd_shift("B")), Needs::Document, "list").under(BOOKMARKS),
    c("edit.clear_bookmarks", "Remove All Bookmarks", EDIT, None, Needs::Document, "x").under(BOOKMARKS),
    c("edit.quick_fix", "Quick Fix", EDIT, Some(Shortcut::cmd("Period")), Needs::Document, "sparkles"),
    c("edit.fix_with_ai", "Fix with AI…", EDIT, Some(Shortcut::cmd_shift("Period")), Needs::Document, "wand-sparkles"),
    c("edit.explain_with_ai", "Explain This Problem…", EDIT, None, Needs::Document, "circle-help"),
    c("edit.fill_values_with_ai", "Fill in Realistic Values…", EDIT, None, Needs::Document, "sparkles"),
    c("edit.complete", "Complete", EDIT, Some(Shortcut::cmd("I")), Needs::Document, "sparkles"),
    c("edit.toggle_comment", "Toggle Comment", EDIT, Some(Shortcut::cmd("Slash")), Needs::Document, "code-xml").sep(),
    c("edit.insert_snippet", "Insert Snippet…", EDIT, Some(Shortcut::cmd_shift("I")), Needs::Document, "text-cursor-input"),
    c("edit.my_snippets", "Edit My Snippets", EDIT, None, Needs::Document, "file-code"),
    c("edit.expand_selection", "Expand Selection", EDIT, Some(Shortcut::cmd_alt("ArrowRight")), Needs::Document, "chevron-right"),
    c("edit.shrink_selection", "Shrink Selection", EDIT, Some(Shortcut::cmd_alt("ArrowLeft")), Needs::Document, "chevron-left"),
    c("edit.fold", "Fold", EDIT, Some(Shortcut::cmd_alt("OpenBracket")), Needs::Document, "chevron-right").sep(),
    c("edit.unfold", "Unfold", EDIT, Some(Shortcut::cmd_alt("CloseBracket")), Needs::Document, "chevron-down"),
    c("edit.fold_all", "Fold All", EDIT, None, Needs::Document, "chevron-right"),
    c("edit.unfold_all", "Unfold All", EDIT, None, Needs::Document, "chevron-down"),
    c("edit.fold_level_1", "Fold Level 1", EDIT, None, Needs::Document, "chevron-right"),
    c("edit.fold_level_2", "Fold Level 2", EDIT, None, Needs::Document, "chevron-right"),
    c("edit.fold_level_3", "Fold Level 3", EDIT, None, Needs::Document, "chevron-right"),
    c("app.preferences", "Preferences…", EDIT, Some(Shortcut::cmd("Comma")), Nothing, "settings").sep(),
    c("app.ai_settings", "AI Settings…", EDIT, None, Nothing, "settings"),
    c("xml.pretty_print", "Format", DOCUMENT, None, Needs::Document, "wand-sparkles"),
    c("xml.minify", "Strip White Space", DOCUMENT, None, Needs::Document, "align-left"),
    c("xml.xinclude", "Expand XIncludes", DOCUMENT, None, Needs::Document, "braces"),
    c("xml.rename_element", "Rename Element, Type or Entity…", DOCUMENT, Some(Shortcut::key("F2")), Needs::Document, "text-cursor-input").sep(),
    c("xml.wrap_in_tag", "Wrap in Tag", DOCUMENT, Some(Shortcut::cmd_alt("W")), Needs::Document, "code-xml"),
    c("xml.unwrap_element", "Unwrap Element", DOCUMENT, None, Needs::Document, "scissors"),
    c("xml.select_element", "Select Element", DOCUMENT, Some(Shortcut::cmd_alt("E")), Needs::Document, "text-cursor-input"),
    c("xml.copy_xpath", "Copy XPath", DOCUMENT, None, Needs::Document, "copy"),
    c("file.sort_keys", "Sort Keys", DOCUMENT, None, Needs::Document, "list").sep(),
    c("file.sort_keys_recursive", "Sort Keys Recursively", DOCUMENT, None, Needs::Document, "list"),
    c("file.sort_keys_natural", "Sort Keys in Natural Order", DOCUMENT, None, Needs::Document, "list").under(SORT_BY),
    c("file.sort_keys_natural_recursive", "Sort Keys in Natural Order Recursively", DOCUMENT, None, Needs::Document, "list").under(SORT_BY),
    c("file.sort_keys_ignoring_case", "Sort Keys Ignoring Case", DOCUMENT, None, Needs::Document, "list").under(SORT_BY),
    c("file.sort_keys_ignoring_case_recursive", "Sort Keys Ignoring Case Recursively", DOCUMENT, None, Needs::Document, "list").under(SORT_BY),
    c("file.convert", "Convert…", DOCUMENT, None, Needs::Document, "arrow-left-right").sep(),
    c("xml.check", "Check Well-formedness", SCHEMA, Some(Shortcut::key("F7")), Needs::Document, "file-check"),
    c("xml.validate", "Validate", SCHEMA, Some(Shortcut::key("F8")), Needs::Document, "shield-check"),
    c("xml.stop_validation", "Stop Validating", SCHEMA, None, Needs::Document, "circle-x"),
    c("xml.validate_invoice", "Validate Invoice", SCHEMA, None, Needs::Document, "file-check"),
    c("project.validate", "Validate Project", SCHEMA, Some(Shortcut::shift_key("F8")), Nothing, "shield-check"),
    c("xml.validate_typing", "Validate While Typing", SCHEMA, None, Nothing, "shield-check").toggle(),
    c("xml.next_problem", "Next Problem", SCHEMA, Some(Shortcut::key("F4")), Needs::Document, "chevron-down").sep(),
    c("xml.previous_problem", "Previous Problem", SCHEMA, Some(Shortcut::shift_key("F4")), Needs::Document, "chevron-up"),
    c("xml.go_to_definition", "Go to Definition", SCHEMA, Some(Shortcut::key("F12")), Needs::Document, "external-link"),
    c("xml.go_to_declaration", "Go to Declaration", SCHEMA, Some(Shortcut::shift_key("F12")), Needs::Document, "book-open"),
    c("project.find_in_schemas", "Find in Schemas…", SCHEMA, None, Nothing, "search"),
    c("xml.assign_schema", "Assign Schema…", SCHEMA, None, Needs::Document, "book-open").sep(),
    c("xml.load_schema", "Load Schema", SCHEMA, None, Needs::Document, "external-link"),
    c("xml.schema_resolution", "Schema Resolution…", SCHEMA, None, Needs::Document, "search"),
    c("xml.map_schema", "Map to a File…", SCHEMA, None, Needs::Document, "book-open"),
    c("xml.generate_schema", "Generate Schema…", SCHEMA, None, Needs::Document, "file-code").sep(),
    c("xml.generate_sample", "Generate Sample XML…", SCHEMA, None, Needs::Document, "sparkles"),
    c("file.generate_schema", "Generate JSON Schema…", SCHEMA, None, Needs::Document, "file-code"),
    c("file.generate_sample", "Generate Sample JSON…", SCHEMA, None, Needs::Document, "sparkles"),
    c("xml.schema_diagram", "Schema Diagram", SCHEMA, None, Needs::Document, "book-open").sep(),
    c("xml.schema_export_svg", "Export Schema Diagram as SVG…", SCHEMA, None, Needs::Document, "file-code"),
    c("xml.schema_documentation", "Generate Schema Documentation…", SCHEMA, None, Needs::Document, "file-text"),
    c("xml.xpath", "Evaluate XPath…", TOOLS, Some(Shortcut::cmd_alt("X")), Needs::Document, "search"),
    c("xml.xpath_with_ai", "Write a Query with AI…", TOOLS, None, Needs::Document, "wand-sparkles"),
    c("xml.transform_with_ai", "Transform with AI…", TOOLS, None, Needs::Document, "wand-sparkles"),
    c("xml.transform", "Transform with XSLT…", TOOLS, Some(Shortcut::key("F10")), Needs::Document, "chevron-right"),
    c("xml.xquery", "Run XQuery…", TOOLS, None, Needs::Document, "chevron-right"),
    c("xml.preview", "Preview in Browser View", TOOLS, None, Needs::Document, "globe"),
    c("file.compare", "Compare Documents…", TOOLS, None, Needs::Document, "files").sep(),
    c("file.merge", "Merge Documents…", TOOLS, None, Needs::Document, "files"),
    c("file.compare_folders", "Compare Folders…", TOOLS, None, Needs::Nothing, "folder"),
    c("xml.openapi", "Send OpenAPI Request…", TOOLS, None, Needs::Document, "cloud").sep(),
    c("xml.soap", "Send SOAP Request…", TOOLS, None, Needs::Document, "cloud"),
    c("xml.soap_debugger", "SOAP Debugger…", TOOLS, None, Needs::Nothing, "cloud"),
    c("xml.einvoice", "E-Rechnung…", TOOLS, None, Needs::Document, "receipt-text").sep(),
    c("xml.einvoice_folder", "Check a Folder of Invoices…", TOOLS, None, Nothing, "folder"),
    c("xml.einvoice_new", "New E-Invoice…", TOOLS, None, Nothing, "receipt-text"),
    c("xml.einvoice_from_pdf", "E-Invoice from a PDF…", TOOLS, None, Nothing, "file-text"),
    c("xml.xbrl", "XBRL Facts…", TOOLS, None, Needs::Document, "rows-3"),
    c("edit.find_in_files", "Find in Files…", TOOLS, Some(Shortcut::cmd_shift("F")), Nothing, "search").sep(),
    c("edit.replace_in_files", "Replace in Files…", TOOLS, None, Nothing, "replace"),
    c("view.palette", "Find tools and commands…", VIEW, Some(Shortcut::cmd("K")), Nothing, "search"),
    c("view.move_tab_left", "Move Tab Left", VIEW, Some(Shortcut::ctrl_shift("PageUp")), Needs::Document, "chevron-left"),
    c("view.move_tab_right", "Move Tab Right", VIEW, Some(Shortcut::ctrl_shift("PageDown")), Needs::Document, "chevron-right"),
    c("view.outline", "Outline", VIEW, None, Nothing, "list-tree").toggle().sep(),
    c("view.grid", "Grid", VIEW, Some(Shortcut::cmd_alt("G")), Needs::Document, "layout-grid").toggle(),
    c("view.entry_helpers", "Entry Helpers", VIEW, None, Nothing, "braces").toggle(),
    c("view.focus_entry_helpers", "Go to Entry Helpers", VIEW, Some(Shortcut::cmd_shift("E")), Needs::Document, "braces"),
    c("view.messages", "Problems", VIEW, None, Nothing, "panel-bottom").toggle(),
    c("view.soft_wrap", "Soft Wrap", VIEW, Some(Shortcut::alt_or_mac_ctrl_alt("Z")), Nothing, "align-left").toggle(),
    c("view.show_whitespace", "Show Whitespace", VIEW, None, Nothing, "type").toggle(),
    c("view.indent_guides", "Indentation Guides", VIEW, None, Nothing, "list-tree").toggle(),
    c("view.split_side_by_side", "Split Side by Side", VIEW, Some(Shortcut::cmd("Backslash")), Needs::Document, "columns-2")
        .toggle()
        .sep()
        .under(SPLIT),
    c("view.split_stacked", "Split Stacked", VIEW, None, Needs::Document, "rows-3").toggle().under(SPLIT),
    c("view.focus_pane_1", "Focus First Pane", VIEW, Some(Shortcut::cmd("1")), Needs::Document, "chevron-left").sep().under(SPLIT),
    c("view.focus_pane_2", "Focus Second Pane", VIEW, Some(Shortcut::cmd("2")), Needs::Document, "chevron-right").under(SPLIT),
    c("view.close_split", "Close Split", VIEW, None, Needs::Document, "x").sep().under(SPLIT),
    c("view.next_document", "Show Next Document", VIEW, None, Needs::Document, "chevron-right"),
    c("view.next_pane", "Focus Next Panel", VIEW, Some(Shortcut::key("F6")), Nothing, "chevron-right").sep(),
    c("view.previous_pane", "Focus Previous Panel", VIEW, Some(Shortcut::shift_key("F6")), Nothing, "chevron-left"),
    c("view.zoom_in", "Zoom In", VIEW, Some(Shortcut::cmd("Equals")), Nothing, "plus").sep(),
    c("view.zoom_out", "Zoom Out", VIEW, Some(Shortcut::cmd("Minus")), Nothing, "minus"),
    c("view.zoom_reset", "Actual Size", VIEW, Some(Shortcut::cmd("0")), Nothing, "search"),
    c("view.theme.system", "Use system theme", VIEW, None, Nothing, "monitor").choice().sep(),
    c("view.theme.light", "Light theme", VIEW, None, Nothing, "sun").choice(),
    c("view.theme.dark", "Dark theme", VIEW, None, Nothing, "moon").choice(),
    c("view.project", "Project", VIEW, None, Nothing, "folder").toggle().sep(),
    c("view.search", "Search", VIEW, None, Nothing, "file-search").toggle(),
    c("view.reset_layout", "Reset Layout", VIEW, None, Nothing, "panel-left"),
    c("view.rail_labels", "Rail Labels", VIEW, None, Nothing, "panel-left").toggle(),
    c("view.tool.query", "Query", VIEW, None, Nothing, "square-terminal").toggle().sep(),
    c("view.tool.compare", "Compare", VIEW, None, Nothing, "git-compare").toggle(),
    c("view.tool.transform", "Transform", VIEW, None, Nothing, "arrow-left-right").toggle(),
    c("view.tool.http", "HTTP & OpenAPI", VIEW, None, Nothing, "send").toggle(),
    c("view.tool.soap", "SOAP", VIEW, None, Nothing, "cloud").toggle(),
    c("view.tool.einvoice", "E-Rechnung", VIEW, None, Nothing, "receipt-text").toggle(),
    c("view.tool.preview", "Preview", VIEW, None, Nothing, "globe").toggle(),
    c("view.tool.xbrl", "XBRL", VIEW, None, Nothing, "rows-3").toggle(),
    c("view.tool.schema", "Schema", VIEW, None, Nothing, "book-open").toggle(),
    c("view.tool.info", "Info", VIEW, None, Nothing, "info").toggle(),
    c("app.keyboard_shortcuts", "Keyboard Shortcuts…", HELP, None, Nothing, "settings"),
    c("help.check_updates", "Check for Updates…", HELP, None, Nothing, "external-link"),
    c("app.about", "About XmlCraft", HELP, None, Nothing, "circle-help"),
];

/// The command with this id.
pub fn command(id: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|c| c.id == id)
}

/// The commands of a top-level menu, in order.
pub fn in_menu(menu: &str) -> impl Iterator<Item = &'static CommandSpec> + '_ {
    COMMANDS.iter().filter(move |c| c.menu == Some(menu))
}

/// Whether the command can run now, judged from the session's documents. State the engine cannot see (which pane is open) is
/// checked by the frontend.
pub fn is_enabled(spec: &CommandSpec, session: &Session) -> bool {
    match spec.needs {
        Needs::Nothing => true,
        Needs::Document => session.has_document(),
        Needs::Undo => session.can_undo(),
        Needs::Redo => session.can_redo(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_look_like_area_dot_name() {
        let mut seen = HashSet::new();
        for c in COMMANDS {
            assert!(seen.insert(c.id), "duplicate id {}", c.id);
            let (area, name) = c.id.split_once('.').unwrap_or_else(|| panic!("{} has no area", c.id));
            assert!(!area.is_empty() && !name.is_empty());
            assert!(c.id.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '_'), "{}", c.id);
        }
    }

    #[test]
    fn every_menu_command_names_a_known_menu() {
        for c in COMMANDS {
            if let Some(menu) = c.menu {
                assert!(MENUS.contains(&menu), "{} is in the unknown menu {menu}", c.id);
            }
        }
    }

    #[test]
    fn no_two_commands_share_a_shortcut() {
        let mut seen = HashSet::new();
        for c in COMMANDS {
            if let Some(s) = c.shortcut {
                assert!(seen.insert(s), "{} reuses a shortcut: {}", c.id, s.label(true));
            }
        }
    }

    #[test]
    fn no_two_commands_share_a_shortcut_on_either_platform() {
        for mac in [true, false] {
            let mut seen = HashSet::new();
            for c in COMMANDS {
                if let Some(s) = c.shortcut {
                    assert!(seen.insert((s.modifiers_on(mac), s.key)), "{} reuses {} (mac: {mac})", c.id, s.label(mac));
                }
            }
        }
    }

    /// Whether a shortcut is ⌥ and a key, with or without ⇧, and neither ⌃ nor ⌘, on macOS.
    fn takes_option_alone_on_macos(s: Shortcut) -> bool {
        let (ctrl, cmd, alt, _) = s.modifiers_on(true);
        alt && !ctrl && !cmd
    }

    #[test]
    fn no_shortcut_is_option_and_a_key_alone_on_macos() {
        // ⌥ (or ⇧⌥) and a key types a character in many keyboard layouts (letters, digits, punctuation): a shortcut must not take it.
        for c in COMMANDS {
            if let Some(s) = c.shortcut {
                assert!(!takes_option_alone_on_macos(s), "{}: {}", c.id, s.label(true));
            }
        }
        assert!(takes_option_alone_on_macos(Shortcut { command: false, shift: true, mac_ctrl: false, alt: true, ctrl_on_mac: false, key: "Slash" }));
        assert!(!takes_option_alone_on_macos(Shortcut::alt_or_mac_ctrl_alt("Z")));
        assert!(!takes_option_alone_on_macos(Shortcut::cmd_alt("OpenBracket")));
    }

    #[test]
    fn labels_are_not_empty_and_commands_have_icons() {
        for c in COMMANDS {
            assert!(!c.label.trim().is_empty() && !c.icon.is_empty(), "{}", c.id);
        }
    }

    #[test]
    fn lookup_finds_a_command_and_not_a_missing_one() {
        assert_eq!(command("view.palette").map(|c| c.label), Some("Find tools and commands…"));
        assert!(command("no.such").is_none() && command("").is_none());
    }

    #[test]
    fn menus_list_their_commands_in_table_order() {
        let view: Vec<&str> = in_menu("View").map(|c| c.id).collect();
        assert_eq!(view.first(), Some(&"view.palette"));
        assert!(view.contains(&"view.theme.dark"));
        assert_eq!(
            in_menu("File").map(|c| c.id).collect::<Vec<_>>(),
            [
                "file.new",
                "file.new_from_template",
                "file.open",
                "file.clear_recent",
                "file.open_folder",
                "file.close_folder",
                "file.save",
                "file.save_as",
                "file.revert",
                "file.close",
                "file.quit"
            ]
        );
        assert_eq!(
            in_menu("Edit").map(|c| c.id).collect::<Vec<_>>(),
            [
                "edit.undo",
                "edit.redo",
                "edit.cut",
                "edit.copy",
                "edit.paste",
                "edit.select_all",
                "edit.find",
                "edit.replace",
                "edit.find_next",
                "edit.find_previous",
                "edit.select_next_occurrence",
                "edit.select_all_occurrences",
                "edit.go_to_line",
                "edit.go_to_matching_tag",
                "edit.toggle_bookmark",
                "edit.next_bookmark",
                "edit.previous_bookmark",
                "edit.bookmarks",
                "edit.clear_bookmarks",
                "edit.quick_fix",
                "edit.fix_with_ai",
                "edit.explain_with_ai",
                "edit.fill_values_with_ai",
                "edit.complete",
                "edit.toggle_comment",
                "edit.insert_snippet",
                "edit.my_snippets",
                "edit.expand_selection",
                "edit.shrink_selection",
                "edit.fold",
                "edit.unfold",
                "edit.fold_all",
                "edit.unfold_all",
                "edit.fold_level_1",
                "edit.fold_level_2",
                "edit.fold_level_3",
                "app.preferences",
                "app.ai_settings"
            ]
        );
        assert_eq!(
            in_menu("Document").map(|c| c.id).collect::<Vec<_>>(),
            [
                "xml.pretty_print",
                "xml.minify",
                "xml.xinclude",
                "xml.rename_element",
                "xml.wrap_in_tag",
                "xml.unwrap_element",
                "xml.select_element",
                "xml.copy_xpath",
                "file.sort_keys",
                "file.sort_keys_recursive",
                "file.sort_keys_natural",
                "file.sort_keys_natural_recursive",
                "file.sort_keys_ignoring_case",
                "file.sort_keys_ignoring_case_recursive",
                "file.convert"
            ]
        );
        assert_eq!(
            in_menu("Schema").map(|c| c.id).collect::<Vec<_>>(),
            [
                "xml.check",
                "xml.validate",
                "xml.stop_validation",
                "xml.validate_invoice",
                "project.validate",
                "xml.validate_typing",
                "xml.next_problem",
                "xml.previous_problem",
                "xml.go_to_definition",
                "xml.go_to_declaration",
                "project.find_in_schemas",
                "xml.assign_schema",
                "xml.load_schema",
                "xml.schema_resolution",
                "xml.map_schema",
                "xml.generate_schema",
                "xml.generate_sample",
                "file.generate_schema",
                "file.generate_sample",
                "xml.schema_diagram",
                "xml.schema_export_svg",
                "xml.schema_documentation"
            ]
        );
        assert_eq!(
            in_menu("Tools").map(|c| c.id).collect::<Vec<_>>(),
            [
                "xml.xpath",
                "xml.xpath_with_ai",
                "xml.transform_with_ai",
                "xml.transform",
                "xml.xquery",
                "xml.preview",
                "file.compare",
                "file.merge",
                "file.compare_folders",
                "xml.openapi",
                "xml.soap",
                "xml.soap_debugger",
                "xml.einvoice",
                "xml.einvoice_folder",
                "xml.einvoice_new",
                "xml.einvoice_from_pdf",
                "xml.xbrl",
                "edit.find_in_files",
                "edit.replace_in_files"
            ]
        );
        // The separators group each menu by topic.
        let separated = |menu: &str| in_menu(menu).filter(|c| c.separator_before).map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(separated("Document"), ["xml.rename_element", "file.sort_keys", "file.convert"]);
        assert_eq!(separated("Schema"), ["xml.next_problem", "xml.assign_schema", "xml.generate_schema", "xml.schema_diagram"]);
        assert_eq!(separated("Tools"), ["file.compare", "xml.openapi", "xml.einvoice", "edit.find_in_files"]);
        assert_eq!(in_menu("XML").count(), 0, "there is no XML menu any more");
        assert_eq!(MENUS, ["File", "Edit", "Document", "Schema", "Tools", "View", "Help"]);
        assert_eq!(in_menu("Nope").count(), 0);
    }

    #[test]
    fn shortcuts_read_like_each_platform() {
        let save = Shortcut::cmd_shift("S");
        assert_eq!(save.label(true), "⇧⌘S");
        assert_eq!(save.label(false), "Ctrl+Shift+S");
        assert_eq!(Shortcut::cmd("K").label(true), "⌘K");
        assert_eq!(Shortcut::key("F8").label(false), "F8");
        assert_eq!(Shortcut { command: true, shift: false, mac_ctrl: true, alt: false, ctrl_on_mac: false, key: "I" }.label(true), "⌃⌘I");
        assert_eq!(Shortcut { command: true, shift: true, mac_ctrl: true, alt: false, ctrl_on_mac: false, key: "I" }.modifier_count(true), 3);
        assert_eq!(Shortcut { command: true, shift: true, mac_ctrl: true, alt: false, ctrl_on_mac: false, key: "I" }.modifier_count(false), 2);
        assert_eq!(Shortcut::alt_or_mac_ctrl_alt("Z").modifier_count(true), 2, "⌃⌥ on macOS");
        assert_eq!(Shortcut::alt_or_mac_ctrl_alt("Z").modifier_count(false), 1, "Alt alone elsewhere");
        assert_eq!(Shortcut::cmd_alt("OpenBracket").label(true), "⌥⌘[");
        assert_eq!(Shortcut::cmd_alt("OpenBracket").label(false), "Ctrl+Alt+[");
        assert_eq!(Shortcut::cmd_alt("OpenBracket").modifier_count(false), 2);
        assert_eq!(Shortcut::cmd_alt("CloseBracket").label(true), "⌥⌘]");
        assert_eq!(Shortcut::cmd("Slash").label(true), "⌘/");
        assert_eq!(Shortcut::cmd("Equals").label(true), "⌘=");
        assert_eq!(Shortcut::cmd("Minus").label(false), "Ctrl+-");
        assert_eq!(Shortcut::cmd("0").label(false), "Ctrl+0");
        assert_eq!(Shortcut::cmd("Comma").label(true), "⌘,");
        assert_eq!(Shortcut::cmd_alt("ArrowRight").label(false), "Ctrl+Alt+→");
        assert_eq!(Shortcut::cmd_shift("Backslash").label(true), "⇧⌘\\");
        assert_eq!(Shortcut::cmd_shift("Backslash").label(false), "Ctrl+Shift+\\");
        assert_eq!(Shortcut::ctrl_shift("PageUp").label(true), "⌃⇧PageUp");
        assert_eq!(Shortcut::ctrl_shift("PageUp").label(false), "Ctrl+Shift+PageUp");
        // Soft Wrap: Alt+Z on Windows and Linux, ⌃⌥Z on macOS (⌥Z types a letter there in many layouts).
        assert_eq!(Shortcut::alt_or_mac_ctrl_alt("Z").label(false), "Alt+Z");
        assert_eq!(Shortcut::alt_or_mac_ctrl_alt("Z").label(true), "⌃⌥Z");
        assert_eq!(command("view.soft_wrap").and_then(|c| c.shortcut).map(|s| s.label(true)).as_deref(), Some("⌃⌥Z"));
        // No menu shows the name egui gives a key.
        for c in COMMANDS {
            if let Some(s) = c.shortcut {
                let (mac, other) = (s.label(true), s.label(false));
                assert!(
                    !mac.contains("Bracket") && !other.contains("Backslash") && !other.contains("Arrow") && !other.contains("Slash"),
                    "{}: {other}",
                    c.id
                );
            }
        }
    }

    #[test]
    fn needs_are_judged_from_the_session() {
        let s = Session::new();
        let quit = command("file.quit").expect("registered");
        assert!(is_enabled(quit, &s));
        let doc = CommandSpec { needs: Needs::Document, ..*quit };
        assert!(!is_enabled(&doc, &s), "no document is open");
        let undo = CommandSpec { needs: Needs::Undo, ..*quit };
        let redo = CommandSpec { needs: Needs::Redo, ..*quit };
        assert!(!is_enabled(&undo, &s) && !is_enabled(&redo, &s));
    }

    #[test]
    fn toggles_and_choices_are_marked() {
        assert_eq!(command("view.outline").map(|c| c.kind), Some(Kind::Toggle));
        assert_eq!(command("view.theme.light").map(|c| c.kind), Some(Kind::Choice));
        assert_eq!(command("file.quit").map(|c| c.kind), Some(Kind::Action));
    }
}
