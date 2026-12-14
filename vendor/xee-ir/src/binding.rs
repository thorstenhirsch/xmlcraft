use std::rc::Rc;

use xee_xpath_ast::{ast::Span, span::Spanned};

use crate::{ir, Variables};

/// A binding consists of a unique variable name and an expression.
#[derive(Debug, Clone)]
pub struct Binding {
    name: ir::Name,
    expr: ir::Expr,
    span: Span,
}

impl Binding {
    #[inline]
    pub fn new(name: ir::Name, expr: ir::Expr, span: Span) -> Self {
        Self { name, expr, span }
    }
}

// XmlCraft patch: a binding's expression is taken apart without recursing
// (#220; see `deep`).
impl Drop for Binding {
    fn drop(&mut self) {
        let placeholder = ir::Expr::Atom(empty_sequence());
        crate::deep::dismantle(std::mem::replace(&mut self.expr, placeholder));
    }
}

/// XmlCraft patch: the atom of no bindings.
fn empty_sequence() -> ir::AtomS {
    Spanned::new(ir::Atom::Const(ir::Const::EmptySequence), (0..0).into())
}

// XmlCraft patch: the bindings are shared, not copied (#220). `bind` and
// `concat` copy the list they extend, and the converter extends the list once
// for every operand of a chain (`1 + 1 + …`, `(1, 1, …)`), so a chain of n
// operands copied n²/2 bindings, each with its whole expression (a function
// body, recursively: deep ones overflowed the stack). Copying an `Rc` copies
// a pointer.
#[derive(Debug, Clone)]
pub struct Bindings {
    bindings: Vec<Rc<Binding>>,
}

impl Bindings {
    pub fn new(binding: Binding) -> Self {
        Self {
            bindings: vec![Rc::new(binding)],
        }
    }

    pub fn empty() -> Self {
        Self {
            bindings: Vec::new(),
        }
    }

    /// Create an atom
    /// Takes the last added binding
    /// If it's already an atom, return it, and pops it from the bindings.
    /// If it's not atom, create a variable based on its name and
    /// return that as an atom.
    pub fn atom(&mut self) -> ir::AtomS {
        // XmlCraft patch: no bindings are the empty sequence, not a panic.
        let Some(last) = self.bindings.last() else {
            return empty_sequence();
        };
        let (want_pop, atom) = match &last.expr {
            ir::Expr::Atom(atom) => (true, atom.clone()),
            _ => (
                false,
                Spanned::new(ir::Atom::Variable(last.name.clone()), last.span),
            ),
        };
        if want_pop {
            self.bindings.pop();
        }
        atom
    }

    /// Given bindings, return a let expression.
    /// This takes all the bindings and wraps it in a let expression.
    pub fn expr(&self) -> ir::ExprS {
        // XmlCraft patch: no bindings are the empty sequence, not a panic.
        let Some((last_binding, bindings)) = self.bindings.split_last() else {
            let atom = empty_sequence();
            let span = atom.span;
            return Spanned::new(ir::Expr::Atom(atom), span);
        };
        let expr = last_binding.expr.clone();
        Spanned::new(
            bindings.iter().rev().fold(expr, |expr, binding| {
                ir::Expr::Let(ir::Let {
                    name: binding.name.clone(),
                    var_expr: Box::new(Spanned::new(binding.expr.clone(), binding.span)),
                    return_expr: Box::new(Spanned::new(expr, last_binding.span)),
                })
            }),
            last_binding.span,
        )
    }

    pub fn atom_bindings(mut self) -> (ir::AtomS, Self) {
        let atom = self.atom();
        (atom, self)
    }

    pub fn bind_expr(&self, variables: &mut Variables, expr: ir::ExprS) -> Self {
        let binding = variables.new_binding(expr.value, expr.span);
        self.bind(binding)
    }

    pub fn bind_expr_no_span(&self, variables: &mut Variables, expr: ir::Expr) -> Self {
        let binding = variables.new_binding(expr, (0..0).into());
        self.bind(binding)
    }

    /// Create a new Bindings by adding the existing binding to it
    pub fn bind(&self, binding: Binding) -> Self {
        let mut bindings = self.clone();
        bindings.bindings.push(Rc::new(binding));
        bindings
    }

    /// Concatenate one bindings object with another, creating a new one.
    pub fn concat(&self, bindings: Bindings) -> Self {
        let mut result = self.clone();
        result.bindings.extend(bindings.bindings);
        result
    }
}
