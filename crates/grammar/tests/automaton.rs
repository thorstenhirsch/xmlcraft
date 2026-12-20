//! Content-model automata: stepping, what is expected, how to finish, determinism, counts and limits.

use xmlcraft_grammar::{
    Ambiguity, Automaton, Competition, CompileError, MAX_DEPTH, MAX_POSITIONS, Name, NamespaceConstraint, Occurs, Particle, State, Term, Wildcard,
};

fn el(name: &str, token: usize) -> Particle {
    Particle::element(Name::local(name), token)
}

/// `(a, b?, c*)`
fn abc() -> Particle {
    Particle::sequence(vec![el("a", 0), el("b", 1).occurring(Occurs::OPTIONAL), el("c", 2).occurring(Occurs::ZERO_OR_MORE)])
}

/// Read the names; the state after the last, or the position of the first that was refused.
fn read(automaton: &Automaton, names: &[&str]) -> Result<State, usize> {
    let mut state = automaton.start();
    for (i, name) in names.iter().enumerate() {
        state = automaton.step(&state, &Name::local(name)).ok_or(i)?.state;
    }
    Ok(state)
}

fn accepts(automaton: &Automaton, names: &[&str]) -> bool {
    read(automaton, names).is_ok_and(|state| automaton.is_accepting(&state))
}

fn compile(p: &Particle) -> Automaton {
    Automaton::compile(p).expect("compiles")
}

#[test]
fn a_sequence_with_optional_and_repeated_parts_is_read_step_by_step() {
    let m = compile(&abc());
    assert!(accepts(&m, &["a"]) && accepts(&m, &["a", "b"]) && accepts(&m, &["a", "c", "c", "c"]) && accepts(&m, &["a", "b", "c"]));
    assert!(!accepts(&m, &[]) && !accepts(&m, &["b"]) && !accepts(&m, &["a", "b", "b"]) && !accepts(&m, &["a", "c", "b"]));
    // The first element that cannot come is the one refused.
    assert_eq!(read(&m, &["a", "c", "b", "c"]).err(), Some(2));
    assert_eq!(read(&m, &["x"]).err(), Some(0));
    // Not complete is not refused.
    assert!(read(&m, &[]).is_ok_and(|s| !m.is_accepting(&s)));
}

#[test]
fn a_step_says_which_particle_took_the_element() {
    let m = compile(&abc());
    let mut state = m.start();
    let mut tokens = Vec::new();
    for name in ["a", "b", "c", "c"] {
        let step = m.step(&state, &Name::local(name)).expect("steps");
        tokens.push(step.token);
        state = step.state;
    }
    assert_eq!(tokens, [0, 1, 2, 2]);
}

#[test]
fn what_may_come_next_and_what_is_mandatory() {
    let m = compile(&abc());
    let names = |state: &State| -> Vec<(String, bool)> { m.expected(state).iter().map(|e| (e.term.to_string(), e.mandatory)).collect() };
    assert_eq!(names(&m.start()), [("a".to_owned(), true)]);
    let after_a = read(&m, &["a"]).expect("reads");
    // Complete already: nothing is mandatory.
    assert_eq!(names(&after_a), [("b".to_owned(), false), ("c".to_owned(), false)]);
    // `(a, (b | c), d)`: after a, one of b and c must come, neither alone is mandatory; d is not next yet.
    let m = compile(&Particle::sequence(vec![el("a", 0), Particle::choice(vec![el("b", 1), el("c", 2)]), el("d", 3)]));
    let after_a = read(&m, &["a"]).expect("reads");
    let expected = m.expected(&after_a);
    assert_eq!(
        expected.iter().map(|e| (e.term.to_string(), e.mandatory, e.token)).collect::<Vec<_>>(),
        [("b".to_owned(), false, 1), ("c".to_owned(), false, 2)]
    );
    // `(a, b?, c)`: after a, c is mandatory and b is not.
    let m = compile(&Particle::sequence(vec![el("a", 0), el("b", 1).occurring(Occurs::OPTIONAL), el("c", 2)]));
    let after_a = read(&m, &["a"]).expect("reads");
    assert_eq!(
        m.expected(&after_a).iter().map(|e| (e.term.to_string(), e.mandatory)).collect::<Vec<_>>(),
        [("b".to_owned(), false), ("c".to_owned(), true)]
    );
    // A term that is in the model twice is said once.
    let m = compile(&Particle::sequence(vec![el("a", 0), el("b", 1).occurring(Occurs::OPTIONAL), el("a", 2)]));
    let after_a = read(&m, &["a"]).expect("reads");
    assert_eq!(m.expected(&after_a).len(), 2);
}

#[test]
fn the_shortest_way_to_finish() {
    let m = compile(&Particle::sequence(vec![
        el("a", 0),
        Particle::choice(vec![Particle::sequence(vec![el("x", 1), el("y", 2)]), el("z", 3)]),
        el("d", 4).occurring(Occurs::new(2, Some(5))),
    ]));
    let names = |state: &State| m.shortest_completion(state).map(|c| c.iter().map(|s| s.term.to_string()).collect::<Vec<_>>());
    assert_eq!(names(&m.start()), Some(["a", "z", "d", "d"].map(str::to_owned).to_vec()));
    assert_eq!(names(&read(&m, &["a", "x"]).expect("reads")), Some(["y", "d", "d"].map(str::to_owned).to_vec()));
    assert_eq!(names(&read(&m, &["a", "z", "d", "d"]).expect("reads")), Some(Vec::new()));
    // The completion is accepted.
    let done: Vec<String> = m.shortest_completion(&m.start()).expect("a way").iter().map(|s| s.term.to_string()).collect();
    assert!(accepts(&m, &done.iter().map(String::as_str).collect::<Vec<_>>()));
    // The tokens come with it.
    assert_eq!(m.shortest_completion(&m.start()).expect("a way").iter().map(|s| s.token).collect::<Vec<_>>(), [0, 3, 4, 4]);
}

#[test]
fn counts_are_unrolled() {
    let counted = |min, max| compile(&el("a", 0).occurring(Occurs::new(min, max)));
    let lengths = |m: &Automaton| -> Vec<usize> { (0..8).filter(|&n| accepts(m, &vec!["a"; n])).collect() };
    assert_eq!(lengths(&counted(2, Some(4))), [2, 3, 4]);
    assert_eq!(lengths(&counted(0, Some(2))), [0, 1, 2]);
    assert_eq!(lengths(&counted(3, None)), [3, 4, 5, 6, 7]);
    assert_eq!(lengths(&counted(1, None)), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(lengths(&counted(0, None)), (0..8).collect::<Vec<_>>());
    assert_eq!(lengths(&counted(0, Some(0))), [0], "an element that may occur no times is not in the model");
    assert_eq!(lengths(&counted(1, Some(1))), [1]);
    // Counts of a group.
    let m = compile(&Particle::sequence(vec![el("a", 0), el("b", 1)]).occurring(Occurs::new(2, Some(3))));
    assert!(accepts(&m, &["a", "b", "a", "b"]) && accepts(&m, &["a", "b", "a", "b", "a", "b"]));
    assert!(!accepts(&m, &["a", "b"]) && !accepts(&m, &["a", "b", "a", "b", "a", "b", "a", "b"]));
    // A group that is nullable inside a count.
    let m = compile(&Particle::sequence(vec![el("a", 0).occurring(Occurs::OPTIONAL)]).occurring(Occurs::new(2, None)));
    assert!(accepts(&m, &[]) && accepts(&m, &["a", "a", "a"]));
}

#[test]
fn nothing_and_the_empty_sequence() {
    let empty = compile(&Particle::sequence(vec![]));
    assert!(accepts(&empty, &[]) && !accepts(&empty, &["a"]));
    assert!(!empty.matches_nothing());
    // A choice of nothing allows nothing, and what follows it cannot be reached.
    let none = compile(&Particle::choice(vec![]));
    assert!(none.matches_nothing() && !accepts(&none, &[]) && !accepts(&none, &["a"]));
    let sequence = compile(&Particle::sequence(vec![el("a", 0), Particle::choice(vec![]), el("b", 1)]));
    assert!(sequence.matches_nothing());
    // Unless it may occur no times.
    let optional = compile(&Particle::sequence(vec![el("a", 0), Particle::choice(vec![]).occurring(Occurs::OPTIONAL), el("b", 1)]));
    assert!(accepts(&optional, &["a", "b"]) && !accepts(&optional, &["a"]));
    // A step that works is on the way to a valid content: `a` followed by nothing possible is refused at once.
    let dead = compile(&Particle::choice(vec![Particle::sequence(vec![el("a", 0), Particle::choice(vec![])]), el("b", 1)]));
    assert_eq!(read(&dead, &["a"]).err(), Some(0));
    assert!(accepts(&dead, &["b"]));
    // Empty groups, however often they occur, are the empty sequence.
    let many = compile(&Particle::sequence(vec![Particle::sequence(vec![]).occurring(Occurs::new(1_000_000_000, Some(u32::MAX))), el("a", 0)]));
    assert!(accepts(&many, &["a"]));
    assert!(compile(&Particle::choice(vec![]).occurring(Occurs::new(3, None))).matches_nothing());
}

#[test]
fn a_model_that_is_not_deterministic_is_found_and_both_particles_are_named() {
    let ambiguous = |p: &Particle| Automaton::compile(p).expect("compiles").check_deterministic();
    let ok = |p: &Particle| assert_eq!(ambiguous(p), Ok(()));
    ok(&abc());
    ok(&Particle::sequence(vec![el("a", 0), el("b", 1)]).occurring(Occurs::ONE_OR_MORE));
    ok(&el("a", 0).occurring(Occurs::new(2, Some(5))));
    ok(&Particle::choice(vec![el("a", 0), el("b", 1), el("c", 2)]).occurring(Occurs::ZERO_OR_MORE));
    // `(a | a)`, `(a?, a)`, `(a*, a)`, `((a, b) | (a, c))`.
    assert_eq!(
        ambiguous(&Particle::choice(vec![el("a", 0), el("a", 1)])),
        Err(Ambiguity { first: 0, second: 1, term: Term::Element(Name::local("a")) })
    );
    assert_eq!(
        ambiguous(&Particle::sequence(vec![el("a", 0).occurring(Occurs::OPTIONAL), el("a", 1)])),
        Err(Ambiguity { first: 0, second: 1, term: Term::Element(Name::local("a")) })
    );
    assert_eq!(
        ambiguous(&Particle::sequence(vec![el("a", 0).occurring(Occurs::ZERO_OR_MORE), el("a", 1)])),
        Err(Ambiguity { first: 0, second: 1, term: Term::Element(Name::local("a")) })
    );
    assert!(
        ambiguous(&Particle::choice(vec![Particle::sequence(vec![el("a", 0), el("b", 1)]), Particle::sequence(vec![el("a", 2), el("c", 3)])]))
            .is_err()
    );
    // The copies of one counted particle do not compete: whichever copy takes `a`, the particle is the same (cos-nonambig asks for the
    // particle). `(a?){1,3}`, `(a{1,2}, b?){2}` (xsdtests ctZ008) and `(a+){1,100}, b, (a+){1,100}` (particlesZ034_a).
    ok(&Particle::sequence(vec![el("a", 0).occurring(Occurs::OPTIONAL)]).occurring(Occurs::new(1, Some(3))));
    ok(&Particle::sequence(vec![el("a", 0).occurring(Occurs::OPTIONAL)]).occurring(Occurs::new(0, Some(3))));
    ok(&Particle::sequence(vec![el("a", 0).occurring(Occurs::new(1, Some(2))), el("b", 1).occurring(Occurs::OPTIONAL)])
        .occurring(Occurs::new(2, Some(2))));
    let a_plus = || Particle::sequence(vec![el("a", 0).occurring(Occurs::ONE_OR_MORE)]).occurring(Occurs::new(1, Some(100)));
    ok(&Particle::sequence(vec![a_plus(), el("b", 1), a_plus()]));
    ok(&Particle::sequence(vec![el("a", 0), el("b", 1).occurring(Occurs::OPTIONAL)]).occurring(Occurs::new(0, Some(3))));
    // Two particles still compete when one is counted: `(a{1,2}, a)`.
    assert!(ambiguous(&Particle::sequence(vec![el("a", 0).occurring(Occurs::new(1, Some(2))), el("a", 1)])).is_err());
    let any_counted = Particle::wildcard(NamespaceConstraint::Any, 0).occurring(Occurs::new(0, Some(1)));
    ok(&Particle::sequence(vec![any_counted]).occurring(Occurs::new(1, Some(3))));
    // Wildcards compete with the elements they let in, and with each other.
    let any = || Particle::wildcard(NamespaceConstraint::Any, 9);
    assert_eq!(
        ambiguous(&Particle::sequence(vec![el("a", 0).occurring(Occurs::OPTIONAL), any()])),
        Err(Ambiguity { first: 0, second: 9, term: Term::Element(Name::local("a")) })
    );
    let ns = |n: &str| Particle::wildcard(NamespaceConstraint::Set(vec![Some(n.to_owned())]), 5);
    ok(&Particle::choice(vec![ns("urn:a"), ns("urn:b")]));
    assert!(ambiguous(&Particle::choice(vec![ns("urn:a"), ns("urn:a")])).is_err());
    ok(&Particle::sequence(vec![Particle::element(Name::new(Some("urn:x"), "e"), 0).occurring(Occurs::OPTIONAL), ns("urn:y")]));
}

#[test]
fn wildcards_take_the_elements_of_the_namespaces_they_let_in() {
    let wildcard = |c: NamespaceConstraint| {
        compile(&Particle::sequence(vec![Particle::element(Name::local("head"), 0), Particle::wildcard(c, 1).occurring(Occurs::ZERO_OR_MORE)]))
    };
    let takes = |m: &Automaton, ns: Option<&str>| {
        let head = m.step(&m.start(), &Name::local("head")).expect("head").state;
        m.step(&head, &Name::new(ns, "x")).map(|s| s.token)
    };
    let any = wildcard(NamespaceConstraint::Any);
    assert_eq!((takes(&any, None), takes(&any, Some("urn:a"))), (Some(1), Some(1)));
    let other = wildcard(NamespaceConstraint::Not(vec![None, Some("urn:t".to_owned())]));
    assert_eq!((takes(&other, None), takes(&other, Some("urn:t")), takes(&other, Some("urn:a"))), (None, None, Some(1)));
    let other_of_none = wildcard(NamespaceConstraint::Not(vec![None]));
    assert_eq!((takes(&other_of_none, None), takes(&other_of_none, Some("urn:a"))), (None, Some(1)));
    let set = wildcard(NamespaceConstraint::Set(vec![None, Some("urn:a".to_owned())]));
    assert_eq!((takes(&set, None), takes(&set, Some("urn:a")), takes(&set, Some("urn:b"))), (Some(1), Some(1), None));
    let nothing = wildcard(NamespaceConstraint::Set(vec![]));
    assert_eq!(takes(&nothing, None), None);
    // What is expected says a wildcard is a wildcard.
    let head = any.step(&any.start(), &Name::local("head")).expect("head").state;
    assert!(matches!(any.expected(&head).first().map(|e| e.term), Some(Term::Wildcard(w)) if w.namespaces == NamespaceConstraint::Any));
}

#[test]
fn long_lists_are_looked_up_by_name() {
    // `(e0 | e1 | … | e199 | ##other)*`
    let mut items: Vec<Particle> = (0..200).map(|i| el(&format!("e{i}"), i)).collect();
    items.push(Particle::wildcard(NamespaceConstraint::Not(vec![None]), 1000));
    let m = compile(&Particle::choice(items).occurring(Occurs::ZERO_OR_MORE));
    let mut state = m.start();
    for (name, token) in [("e0", 0), ("e199", 199), ("e57", 57), ("e57", 57)] {
        let step = m.step(&state, &Name::local(name)).expect("takes it");
        assert_eq!(step.token, token);
        state = step.state;
    }
    // An element of a namespace falls to the wildcard; one in none, that is not listed, is refused.
    assert_eq!(m.step(&state, &Name::new(Some("urn:other"), "e0")).map(|s| s.token), Some(1000));
    assert_eq!(m.step(&state, &Name::local("nope")).map(|s| s.token), None);
    assert!(m.is_accepting(&state));
    // The wildcard lets in only elements in a namespace, so it does not compete with the listed ones.
    assert!(m.check_deterministic().is_ok());
}

#[test]
fn a_model_with_a_bad_count_is_refused() {
    assert_eq!(Automaton::compile(&el("a", 0).occurring(Occurs::new(3, Some(2)))).err(), Some(CompileError::BadOccurs { min: 3, max: 2 }));
    // Wherever it is.
    let nested = Particle::sequence(vec![el("x", 0), Particle::choice(vec![el("a", 1).occurring(Occurs::new(2, Some(1)))])]);
    assert!(matches!(Automaton::compile(&nested), Err(CompileError::BadOccurs { .. })));
}

#[test]
fn a_model_that_is_too_big_or_too_deep_is_refused_quickly() {
    let started = std::time::Instant::now();
    // Counts inside counts multiply while they are unrolled: a thousand copies of a thousand copies of a group of 101 positions.
    let group = || Particle::sequence((0..101).map(|i| el("a", i)).collect());
    let nested = Particle::sequence(vec![group().occurring(Occurs::new(1, Some(1000)))]).occurring(Occurs::new(1, Some(9)));
    assert!(Automaton::compile(&nested).is_ok(), "the inner count is counted, the outer one unrolled");
    let wide = Particle::sequence((0..MAX_POSITIONS + 1).map(|i| el("a", i)).collect());
    assert_eq!(Automaton::compile(&wide).err(), Some(CompileError::TooLarge));
    // Nesting.
    let mut deep = el("a", 0);
    for _ in 0..MAX_DEPTH + 10 {
        deep = Particle::sequence(vec![deep]);
    }
    assert_eq!(Automaton::compile(&deep).err(), Some(CompileError::TooDeep));
    let mut fine = el("a", 0);
    for _ in 0..MAX_DEPTH - 1 {
        fine = Particle::sequence(vec![fine]);
    }
    assert!(Automaton::compile(&fine).is_ok());
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "took {:?}", started.elapsed());
}

#[test]
fn a_deterministic_model_is_at_one_position() {
    let m =
        compile(&Particle::sequence(vec![el("a", 0), Particle::choice(vec![el("b", 1), el("c", 2)]).occurring(Occurs::ZERO_OR_MORE), el("d", 3)]));
    assert!(m.check_deterministic().is_ok());
    let mut state = m.start();
    for name in ["a", "b", "c", "b", "d"] {
        state = m.step(&state, &Name::local(name)).expect("steps").state;
        assert_eq!(state.alternatives(), 1);
    }
    // A model that is not deterministic is still read, at several positions.
    let m = compile(&Particle::sequence(vec![el("a", 0).occurring(Occurs::ZERO_OR_MORE), el("a", 1), el("b", 2)]));
    let state = m.step(&m.start(), &Name::local("a")).expect("steps").state;
    assert_eq!(state.alternatives(), 2);
    assert!(accepts(&m, &["a", "a", "a", "b"]) && !accepts(&m, &["a", "a"]) && accepts(&m, &["a", "b"]));
}

#[test]
fn a_wildcard_can_leave_out_namespaces_and_names() {
    let n = |s: &str| Some(s.to_owned());
    let not = NamespaceConstraint::Not(vec![n("urn:t")]);
    // Unlike `##other`, a `notNamespace` list without `##local` lets in no namespace.
    assert!(not.allows(None) && not.allows(Some("urn:a")) && !not.allows(Some("urn:t")));
    let w = Wildcard::new(not).except([Name::local("b"), Name::local("a"), Name::local("b")]);
    assert_eq!(w.excepted(), &[Name::local("a"), Name::local("b")]);
    assert!(w.allows(&Name::local("c")) && !w.allows(&Name::local("a")) && !w.allows(&Name::new(Some("urn:t"), "c")));
    let m = compile(&Particle::wildcard(w, 3).occurring(Occurs::ZERO_OR_MORE));
    assert_eq!(m.step(&m.start(), &Name::local("c")).map(|s| s.token), Some(3));
    assert_eq!(m.step(&m.start(), &Name::local("b")).map(|s| s.token), None);
    // Two `not` lists always share namespaces; a `not` list and a set share those the list leaves in.
    assert!(NamespaceConstraint::Not(vec![None]).overlaps(&NamespaceConstraint::Not(vec![n("urn:a")])));
    assert!(!NamespaceConstraint::Not(vec![None, n("urn:a")]).overlaps(&NamespaceConstraint::Set(vec![None, n("urn:a")])));
    assert!(NamespaceConstraint::Not(vec![None]).overlaps(&NamespaceConstraint::Set(vec![None, n("urn:a")])));
    // A wildcard that leaves out the element's name does not compete with it.
    let a_or_any_else = Particle::choice(vec![el("a", 0), Particle::wildcard(Wildcard::new(NamespaceConstraint::Any).except([Name::local("a")]), 1)]);
    assert!(compile(&a_or_any_else).check_deterministic().is_ok());
}

#[test]
fn in_xsd_1_1_an_element_particle_wins_over_a_wildcard() {
    // `(##any?, a)`: in 1.0 the two compete; in 1.1 an `a` is the element's, so `a a` is not valid (Structures §3.8.4.1.1, note).
    let model = Particle::sequence(vec![Particle::wildcard(NamespaceConstraint::Any, 9).occurring(Occurs::OPTIONAL), el("a", 0)]);
    assert!(Automaton::compile(&model).expect("compiles").check_deterministic().is_err());
    let m = Automaton::compile_with(&model, Competition::ElementWins).expect("compiles");
    assert!(m.check_deterministic().is_ok());
    let first = m.step(&m.start(), &Name::local("a")).expect("a");
    assert_eq!(first.token, 0);
    assert!(m.is_accepting(&first.state));
    assert!(m.step(&first.state, &Name::local("a")).is_none());
    // Something else goes to the wildcard.
    let x = m.step(&m.start(), &Name::local("x")).expect("x");
    assert_eq!(x.token, 9);
    assert!(accepts(&m, &["x", "a"]));
    // In 1.0 both are taken: the step is to two positions.
    let old = Automaton::compile(&model).expect("compiles");
    assert_eq!(old.step(&old.start(), &Name::local("a")).map(|s| s.state.alternatives()), Some(2));
    // Two wildcards still compete.
    let two = Particle::choice(vec![Particle::wildcard(NamespaceConstraint::Any, 1), Particle::wildcard(NamespaceConstraint::Not(vec![None]), 2)]);
    assert!(Automaton::compile_with(&two, Competition::ElementWins).expect("compiles").check_deterministic().is_err());
    // And two elements.
    assert!(
        Automaton::compile_with(&Particle::choice(vec![el("a", 0), el("a", 1)]), Competition::ElementWins)
            .expect("compiles")
            .check_deterministic()
            .is_err()
    );
}

#[test]
fn a_wildcard_is_shown_with_the_names_it_leaves_out() {
    let show = |w: Wildcard| Term::Wildcard(w).to_string();
    assert_eq!(show(Wildcard::new(NamespaceConstraint::Any)), "##any");
    assert_eq!(show(Wildcard::new(NamespaceConstraint::Any).except([Name::local("a")])), "##any except a");
    let many = Wildcard::new(NamespaceConstraint::Set(vec![None])).except(["a", "b", "c", "d", "e"].map(Name::local));
    assert_eq!(show(many), "{##local}:* except a b c and 2 more");
}

/// Large counts are counted, not unrolled: they are read exactly, in time and memory that do not grow with the count.
#[test]
fn large_counts_are_counted_exactly_and_quickly() {
    let started = std::time::Instant::now();
    let count = |min: u32, max: Option<u32>| compile(&el("a", 0).occurring(Occurs::new(min, max)));
    // a{1, MAX_POSITIONS + 1}, a{u32::MAX,} and a{0, u32::MAX}, which unrolling refused.
    let m = count(1, Some(MAX_POSITIONS as u32 + 1));
    assert!(m.has_counters() && m.position_count() == 1);
    assert!(!accepts(&m, &[]) && accepts(&m, &["a"]) && accepts(&m, &vec!["a"; MAX_POSITIONS + 1]));
    assert!(!accepts(&m, &vec!["a"; MAX_POSITIONS + 2]));
    let m = count(u32::MAX, None);
    assert!(!accepts(&m, &vec!["a"; 10_000]));
    assert_eq!(m.shortest_completion(&m.start()), None, "a completion of four billion is not searched for");
    let m = count(0, Some(u32::MAX));
    assert!(accepts(&m, &[]) && accepts(&m, &vec!["a"; 20_000]));
    // The counts of xsdtests particlesA012: a{2,1000000} with a minimum that is mandatory and a completion that is found.
    let m = count(2, Some(1_000_000));
    assert!(!accepts(&m, &["a"]) && accepts(&m, &["a", "a"]));
    let one = m.step(&m.start(), &Name::local("a")).expect("a").state;
    assert_eq!(m.shortest_completion(&one).map(|c| c.len()), Some(1));
    assert!(m.expected(&one).iter().all(|e| e.mandatory));
    // Exactly n, then something else: (a{5000}, b).
    let m = compile(&Particle::sequence(vec![el("a", 0).occurring(Occurs::new(5000, Some(5000))), el("b", 1)]));
    assert!(m.check_deterministic().is_ok(), "leaving a count of exactly 5000 and going on with it never compete");
    let mut word = vec!["a"; 5000];
    word.push("b");
    assert!(accepts(&m, &word));
    assert_eq!(read(&m, &["a", "b"]).err(), Some(1));
    assert_eq!(read(&m, &vec!["a"; 5001]).err(), Some(5000));
    // A count of nullable copies (`(a?){0,50000}`) whose follow lists unrolling made enormous.
    let m = compile(&Particle::sequence(vec![el("a", 0).occurring(Occurs::OPTIONAL)]).occurring(Occurs::new(0, Some(50_000))));
    assert!(accepts(&m, &vec!["a"; 50_000]) && !accepts(&m, &vec!["a"; 50_001]));
    // Counts inside counts, each larger than would be unrolled (the hostile nest of xsdtests mgG014): one counter, as
    // `(x{0,n}){0,m}` is `x{0,n*m}`.
    let mut nest = Particle::sequence(vec![el("a", 0), el("b", 1)]);
    for _ in 0..40 {
        nest = Particle::sequence(vec![nest]).occurring(Occurs::new(0, Some(999_999_999)));
    }
    let m = compile(&nest);
    assert!(accepts(&m, &["a", "b", "a", "b"]) && !accepts(&m, &["a", "a"]));
    assert!(m.check_deterministic().is_ok());
    let mut state = m.start();
    for name in ["a", "b"].repeat(500) {
        state = m.step(&state, &Name::local(name)).expect("steps").state;
    }
    assert_eq!(state.alternatives(), 1);
    // Counts inside counts that cannot be merged ((a, b){2,5000}){2,5000} are read at a few configurations, not refused.
    let pair = Particle::sequence(vec![el("a", 0), el("b", 1)]);
    let m = compile(&Particle::sequence(vec![pair.occurring(Occurs::new(2, Some(5000)))]).occurring(Occurs::new(2, Some(5000))));
    assert!(!accepts(&m, &["a", "b", "a", "b"]) && accepts(&m, &["a", "b"].repeat(4)) && accepts(&m, &["a", "b"].repeat(3000)));
    // Hostile: counts that cannot be merged, nested twenty deep around an optional element, so that every `a` may be counted at any
    // level. The configurations are capped, so reading stays bounded.
    let mut hostile = el("a", 0).occurring(Occurs::OPTIONAL);
    for _ in 0..20 {
        hostile = Particle::sequence(vec![hostile]).occurring(Occurs::new(2, Some(5000)));
    }
    let m = compile(&hostile);
    let mut state = m.start();
    for _ in 0..300 {
        state = m.step(&state, &Name::local("a")).expect("steps").state;
    }
    assert!(m.is_accepting(&state));
    let _ = m.shortest_completion(&state);
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "took {:?}", started.elapsed());
}

/// The same model reads the same whether a count is unrolled or counted.
#[test]
fn a_counted_model_reads_like_the_unrolled_one() {
    let model = Particle::sequence(vec![
        Particle::sequence(vec![el("a", 0).occurring(Occurs::new(1, Some(2))), el("b", 1).occurring(Occurs::OPTIONAL)])
            .occurring(Occurs::new(2, Some(3))),
        el("c", 2).occurring(Occurs::new(0, Some(2))),
    ]);
    let unrolled = compile(&model);
    let counted = Automaton::compile_unrolling(&model, Competition::Forbidden, 0).expect("compiles");
    assert!(!unrolled.has_counters() && counted.has_counters());
    let letters = ["a", "b", "c"];
    let mut words: Vec<Vec<&str>> = vec![Vec::new()];
    let mut layer: Vec<Vec<&str>> = vec![Vec::new()];
    for _ in 0..8 {
        layer = layer.iter().flat_map(|w| letters.iter().map(move |l| [w.clone(), vec![*l]].concat())).collect();
        words.extend(layer.iter().cloned());
    }
    for word in &words {
        assert_eq!(accepts(&unrolled, word), accepts(&counted, word), "{word:?}");
    }
    assert_eq!(unrolled.check_deterministic().is_ok(), counted.check_deterministic().is_ok());
}

/// A count around a count is read in constant time per child, exactly: the counts are kept as ranges, and a count of one counted
/// particle is one count where that is exact. (These took 13 to 57 seconds with a configuration for each counter value.)
#[test]
fn a_count_of_a_count_is_read_in_constant_time_per_child() {
    let started = std::time::Instant::now();
    let nest = |min: u32, max: u32| {
        compile(&Particle::sequence(vec![el("a", 0).occurring(Occurs::new(min, Some(max)))]).occurring(Occurs::new(0, Some(1_000_000))))
    };
    let read_many = |m: &Automaton, n: usize| -> (bool, bool, usize) {
        let mut state = m.start();
        let mut most = 0;
        for _ in 0..n {
            state = match m.step(&state, &Name::local("a")) {
                Some(step) => step.state,
                None => return (false, state.is_exact(), most),
            };
            most = most.max(state.alternatives());
        }
        (m.is_accepting(&state), state.is_exact(), most)
    };
    // (a{2,3}){0,1000000} and (a{2,2000}){0,1000000}: every number of `a` from 2 on.
    for m in [nest(2, 3), nest(2, 2000)] {
        assert_eq!(read_many(&m, 100_000), (true, true, 1));
        assert!(!accepts(&m, &["a"]) && accepts(&m, &[]) && accepts(&m, &["a", "a"]));
    }
    // (a{3,4}){0,1000000} has gaps (1, 2 and 5 are not allowed), so it is not one count; its ranges keep it small and exact.
    let gaps = nest(3, 4);
    for n in 0..12 {
        assert_eq!(accepts(&gaps, &vec!["a"; n]), ![1, 2, 5].contains(&n), "{n}");
    }
    let (ok, exact, _) = read_many(&gaps, 100_000);
    assert!(ok && exact);
    // (a{3000,3001}){0,1000000}: two counters, gaps until 3000 * 3001.
    let wide = nest(3000, 3001);
    assert!(!accepts(&wide, &vec!["a"; 3002]) && accepts(&wide, &vec!["a"; 6001]) && !accepts(&wide, &vec!["a"; 6003]));
    let (ok, exact, _) = read_many(&wide, 30_000);
    assert!(ok && exact);
    assert!(started.elapsed() < std::time::Duration::from_secs(4), "took {:?}", started.elapsed());
}

/// Past its limit a state gives its counters up: it is no longer exact, and it refuses nothing the model allows.
#[test]
fn past_the_limit_the_counters_are_given_up_and_nothing_valid_is_refused() {
    let model = Particle::sequence(vec![el("a", 0).occurring(Occurs::new(3, Some(4)))]).occurring(Occurs::new(0, Some(1_000_000)));
    let m = Automaton::compile_unrolling(&model, Competition::Forbidden, 0).expect("compiles").giving_up_past(0);
    let a = m.step(&m.start(), &Name::local("a")).expect("a").state;
    assert!(!a.is_exact());
    for n in [0, 3, 4, 6, 7, 8, 100] {
        assert!(accepts(&m, &vec!["a"; n]), "{n} is valid and must not be refused");
    }
    assert!(m.shortest_completion(&a).is_some());
    assert!(read(&m, &["a", "b"]).is_err(), "an element the model has no place for is still refused");
}
