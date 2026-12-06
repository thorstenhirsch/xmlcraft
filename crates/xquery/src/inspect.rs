//! What the profiler and the debugger are told about a compiled query ([`xmlcraft_query::ProgramInfo`]), found from its syntax tree
//! and the compiled program, and the FLWOR clauses of the query (for the profiler's table of clauses).
//!
//! - **Declared functions.** The compiler builds the functions of the prolog first, the query's own in the order of the prolog and then
//!   those of the prelude, each a closure made at the start of the program's body; the engine numbers a function's closure after the
//!   functions inside it. So the first closures the body makes are the query's functions, in order. Each one found is checked: every
//!   place its code has is inside its declaration (else none is named).
//! - **Variables.** Every reference `$x` is a read (see `xmlcraft_query::program`), as is the declaration of a typed clause variable
//!   (its type is checked by reading it). A `for` clause and `some`/`every` are loops binding their variables; `let` binds the value of
//!   its expression; the variables of a clause are in scope from its end to the end of its FLWOR expression.

use std::ops::Range;

use xee_interpreter::interpreter::Program;
use xee_interpreter::interpreter::instruction::{Instruction, decode_instructions};
use xmlcraft_query::{FunctionInfo, LetInfo, LoopInfo, ProgramInfo};

use crate::ast::{Clause, Decl, Expr, ExprS, Module, VarBinding, written};

/// The most characters of a label.
const LABEL_CHARS: usize = 80;
/// The most entries of each list (a query with more has them unnamed).
const MAX_ENTRIES: usize = 50_000;

/// What a FLWOR clause is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClauseKind {
    For,
    Let,
    Window,
    Where,
    OrderBy,
    GroupBy,
    Count,
    Return,
}

impl ClauseKind {
    /// `for`, `let`, `window`, `where`, `order by`, `group by`, `count`, `return`.
    pub fn name(self) -> &'static str {
        match self {
            ClauseKind::For => "for",
            ClauseKind::Let => "let",
            ClauseKind::Window => "window",
            ClauseKind::Where => "where",
            ClauseKind::OrderBy => "order by",
            ClauseKind::GroupBy => "group by",
            ClauseKind::Count => "count",
            ClauseKind::Return => "return",
        }
    }
}

/// A FLWOR clause (or the `return` of one) and its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClauseInfo {
    pub kind: ClauseKind,
    /// `for $x in …`, `where …`, `return …`.
    pub label: String,
    /// The clause's place (for `return`, its expression's).
    pub span: Range<usize>,
    /// The expression the clause evaluates (a `for`'s or a `let`'s binding sequence, a `where`'s condition, the `return`).
    pub expression: Option<Range<usize>>,
}

fn var_name(v: &VarBinding) -> String {
    format!("${}", written(&v.name))
}

/// The text of a span on one line, cut.
fn text_of(query: &str, span: &Range<usize>) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut space = false;
    for c in query.get(span.clone()).unwrap_or_default().chars() {
        if c.is_whitespace() {
            space = count > 0;
            continue;
        }
        if count >= LABEL_CHARS {
            out.push('…');
            break;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// A label that starts with `keyword`, unless the text already does.
fn labelled(keyword: &str, text: String) -> String {
    if text.starts_with(keyword) { text } else { format!("{keyword} {text}") }
}

struct Walk<'q> {
    query: &'q str,
    info: ProgramInfo,
    clauses: Vec<ClauseInfo>,
}

impl Walk<'_> {
    fn push_read(&mut self, span: &Range<usize>, name: String) {
        if self.info.reads.len() < MAX_ENTRIES && !span.is_empty() {
            self.info.reads.push((span.clone(), name));
        }
    }

    /// Everything of one expression and the expressions in it (without recursion: the tree can be deep).
    fn expression(&mut self, root: &ExprS) {
        let mut stack: Vec<&ExprS> = vec![root];
        while let Some(e) = stack.pop() {
            match &e.value {
                Expr::VarRef(name) => self.push_read(&e.span, format!("${}", written(name))),
                Expr::Flwor { clauses, ret } => self.flwor(e, clauses, ret),
                Expr::Quantified { bindings, .. } => {
                    for (var, _) in bindings {
                        if self.info.loops.len() < MAX_ENTRIES {
                            self.info.loops.push(LoopInfo {
                                span: e.span.clone(),
                                variable: Some(var_name(var)),
                                position: None,
                                scope: e.span.clone(),
                            });
                        }
                    }
                }
                Expr::Typeswitch { cases, default_var, .. } => {
                    for var in cases.iter().filter_map(|c| c.var.as_ref()).chain(default_var.as_deref()) {
                        self.push_read(&var.span, var_name(var));
                    }
                }
                _ => {}
            }
            // (Reversed, so that the parts are taken in the order of the text.)
            let mut children = e.value.children();
            children.reverse();
            stack.extend(children);
        }
    }

    fn flwor(&mut self, e: &ExprS, clauses: &[crate::ast::Spanned<Clause>], ret: &ExprS) {
        let end = e.span.end;
        // The whole expression on one line, so that it is told from its first clause (which starts the same).
        if self.info.labels.len() < MAX_ENTRIES {
            self.info.labels.push((e.span.clone(), text_of(self.query, &e.span)));
        }
        // The variables bound so far, as the compiler binds them again after a clause that needs the whole tuple stream (each
        // once, in order; see `compile.rs`).
        let mut bound: Vec<String> = Vec::new();
        for c in clauses {
            let scope = c.span.end..end;
            let text = text_of(self.query, &c.span);
            self.rebound(c, &bound, &scope);
            add_bound(&mut bound, &c.value);
            let (kind, label, expression) = match &c.value {
                Clause::For { var, position, expr, .. } => {
                    if self.info.loops.len() < MAX_ENTRIES {
                        self.info.loops.push(LoopInfo {
                            span: c.span.clone(),
                            variable: Some(var_name(var)),
                            position: position.as_ref().map(var_name),
                            scope: scope.clone(),
                        });
                    }
                    self.push_read(&var.span, var_name(var));
                    (ClauseKind::For, labelled("for", text), Some(expr.span.clone()))
                }
                Clause::Let { var, expr } => {
                    if self.info.lets.len() < MAX_ENTRIES {
                        self.info.lets.push(LetInfo { expression: expr.span.clone(), name: var_name(var), scope: scope.clone() });
                    }
                    self.push_read(&var.span, var_name(var));
                    (ClauseKind::Let, labelled("let", text), Some(expr.span.clone()))
                }
                Clause::Window(w) => {
                    self.hidden_loop(&c.span, &scope);
                    for v in window_vars(w) {
                        self.push_read(&v.span, var_name(v));
                    }
                    let keyword = if w.tumbling { "for tumbling window" } else { "for sliding window" };
                    (ClauseKind::Window, labelled(keyword, text), Some(w.expr.span.clone()))
                }
                Clause::Where(cond) => (ClauseKind::Where, labelled("where", text), Some(cond.span.clone())),
                Clause::OrderBy { .. } => {
                    self.hidden_loop(&c.span, &scope);
                    let keyword = if text.starts_with("stable") { "stable order by" } else { "order by" };
                    (ClauseKind::OrderBy, labelled(keyword, text), None)
                }
                Clause::GroupBy(specs) => {
                    self.hidden_loop(&c.span, &scope);
                    // (`group by $k` reads `$k` there for the key, and a typed one is read there by its type check.)
                    for spec in specs {
                        self.push_read(&spec.var.span, var_name(&spec.var));
                    }
                    (ClauseKind::GroupBy, labelled("group by", text), None)
                }
                Clause::Count(var) => {
                    // (The count is the position in the loop over the tuples.)
                    if self.info.loops.len() < MAX_ENTRIES {
                        self.info.loops.push(LoopInfo { span: c.span.clone(), variable: None, position: Some(var_name(var)), scope: scope.clone() });
                    }
                    self.push_read(&var.span, var_name(var));
                    (ClauseKind::Count, labelled("count", text), None)
                }
            };
            if self.info.labels.len() < MAX_ENTRIES {
                self.info.labels.push((c.span.clone(), label.clone()));
            }
            if self.clauses.len() < MAX_ENTRIES {
                self.clauses.push(ClauseInfo { kind, label, span: c.span.clone(), expression });
            }
        }
        if self.clauses.len() < MAX_ENTRIES {
            let label = labelled("return", text_of(self.query, &ret.span));
            self.clauses.push(ClauseInfo { kind: ClauseKind::Return, label, span: ret.span.clone(), expression: Some(ret.span.clone()) });
        }
    }

    /// The variables a clause binds again with its own place as their expression's: after `order by`, `group by` and `count` the
    /// ones bound before (and the grouping variables), in a window the window's and its conditions' variables.
    fn rebound(&mut self, c: &crate::ast::Spanned<Clause>, bound: &[String], scope: &Range<usize>) {
        let names: Vec<String> = match &c.value {
            Clause::OrderBy { .. } | Clause::Count(_) => bound.to_vec(),
            Clause::GroupBy(specs) => bound.iter().cloned().chain(specs.iter().map(|s| var_name(&s.var))).collect(),
            Clause::Window(w) => window_vars(w).into_iter().map(var_name).collect(),
            _ => return,
        };
        for name in names {
            if self.info.lets.len() < MAX_ENTRIES {
                self.info.lets.push(LetInfo { expression: c.span.clone(), name, scope: scope.clone() });
            }
        }
    }

    /// A loop over a stream the compiler made (tuples, windows): neither a variable nor the context item.
    fn hidden_loop(&mut self, span: &Range<usize>, scope: &Range<usize>) {
        if self.info.loops.len() < MAX_ENTRIES {
            self.info.loops.push(LoopInfo { span: span.clone(), variable: None, position: None, scope: scope.clone() });
        }
    }
}

/// A window's variables in the order the compiler binds them: the window's, then the start condition's and the end condition's
/// (current, position, previous, next).
fn window_vars(w: &crate::ast::Window) -> Vec<&VarBinding> {
    let conds = std::iter::once(&w.start).chain(w.end.as_ref().map(|(_, e)| e));
    std::iter::once(&w.var).chain(conds.flat_map(|c| [&c.current, &c.position, &c.previous, &c.next].into_iter().flatten())).collect()
}

/// Add the variables a clause binds to `bound` (each once), as the compiler lists the variables of the tuples.
fn add_bound(bound: &mut Vec<String>, clause: &Clause) {
    let mut add = |name: String| {
        if !bound.contains(&name) {
            bound.push(name);
        }
    };
    match clause {
        Clause::For { var, position, .. } => {
            add(var_name(var));
            if let Some(p) = position {
                add(var_name(p));
            }
        }
        Clause::Let { var, .. } => add(var_name(var)),
        Clause::Window(w) => window_vars(w).into_iter().for_each(|v| add(var_name(v))),
        Clause::Count(v) => add(var_name(v)),
        Clause::GroupBy(specs) => specs.iter().for_each(|s| add(var_name(&s.var))),
        Clause::Where(_) | Clause::OrderBy { .. } => {}
    }
}

/// The program's information and the query's FLWOR clauses (in the order of the text).
pub(crate) fn inspect(module: &Module, program: &Program, query: &str) -> (ProgramInfo, Vec<ClauseInfo>) {
    let mut walk = Walk { query, info: ProgramInfo::default(), clauses: Vec::new() };
    let mut functions = Vec::new();
    for decl in &module.prolog {
        match &decl.value {
            Decl::Function(f) => {
                for p in &f.params {
                    walk.push_read(&p.span, format!("${}", written(&p.name)));
                }
                if let Some(body) = &f.body {
                    let name = format!("{}#{}", written(&f.name), f.params.len());
                    let params = f.params.iter().map(|p| format!("${}", written(&p.name))).collect();
                    functions.push(FunctionInfo { function: None, name, params, hidden: 1, declaration: decl.span.clone(), body: body.span.clone() });
                    walk.expression(body);
                }
            }
            Decl::Variable { value: Some(value), .. } => walk.expression(value),
            Decl::ContextItem { value: Some(value), .. } => walk.expression(value),
            _ => {}
        }
    }
    if let Some(body) = &module.body {
        walk.expression(body);
    }
    place_functions(program, &mut functions);
    walk.info.functions = functions;
    walk.info.main = program.functions.len().checked_sub(1);
    walk.clauses.sort_by_key(|c| (c.span.start, c.span.end));
    (walk.info, walk.clauses)
}

/// Which engine function each declared function is (see the module): the first closures the body makes, checked by their places.
fn place_functions(program: &Program, functions: &mut [FunctionInfo]) {
    let Some(main) = program.functions.last() else { return };
    let ids: Vec<usize> = decode_instructions(&main.chunk)
        .into_iter()
        .filter_map(|i| match i {
            Instruction::Closure(id) => Some(usize::from(id)),
            _ => None,
        })
        .take(functions.len())
        .collect();
    if ids.len() < functions.len() {
        return;
    }
    let inside = |id: usize, declaration: &Range<usize>| {
        program.functions.get(id).is_some_and(|f| {
            f.spans.iter().map(|s| s.range()).filter(|s| !s.is_empty()).all(|s| declaration.start <= s.start && s.end <= declaration.end)
        })
    };
    if !functions.iter().zip(&ids).all(|(f, &id)| inside(id, &f.declaration)) {
        return;
    }
    for (f, id) in functions.iter_mut().zip(ids) {
        f.function = Some(id);
    }
}
