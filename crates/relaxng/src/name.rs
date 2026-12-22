//! Name classes (the specification's §6.1): which names an element or attribute pattern matches.

/// A set of expanded names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum NameClass {
    AnyName { except: Option<Box<NameClass>> },
    NsName { ns: String, except: Option<Box<NameClass>> },
    Name { ns: String, local: String },
    Choice(Vec<NameClass>),
}

/// A name no document can have (a local name cannot start with a space), to stand for "any other local name" or "any other namespace".
const OTHER: &str = " other";

impl NameClass {
    pub(crate) fn contains(&self, ns: &str, local: &str) -> bool {
        match self {
            Self::AnyName { except } => !except.as_ref().is_some_and(|e| e.contains(ns, local)),
            Self::NsName { ns: own, except } => own == ns && !except.as_ref().is_some_and(|e| e.contains(ns, local)),
            Self::Name { ns: n, local: l } => n == ns && l == local,
            Self::Choice(all) => all.iter().any(|c| c.contains(ns, local)),
        }
    }

    /// Whether some name is in both. Every set that a name class can describe is decided by the names it mentions and by one other
    /// name of each namespace it mentions and one of no mentioned namespace, so those are tried.
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        let mut samples = Vec::new();
        self.representatives(&mut samples);
        other.representatives(&mut samples);
        samples.iter().any(|(ns, local)| self.contains(ns, local) && other.contains(ns, local))
    }

    fn representatives<'a>(&'a self, out: &mut Vec<(&'a str, &'a str)>) {
        match self {
            Self::AnyName { except } => {
                out.push((OTHER, OTHER));
                if let Some(e) = except {
                    e.representatives(out);
                }
            }
            Self::NsName { ns, except } => {
                out.push((ns, OTHER));
                if let Some(e) = except {
                    e.representatives(out);
                }
            }
            Self::Name { ns, local } => out.push((ns, local)),
            Self::Choice(all) => all.iter().for_each(|c| c.representatives(out)),
        }
    }

    /// Whether it holds infinitely many names (it has an `anyName` or an `nsName`).
    pub(crate) fn is_infinite(&self) -> bool {
        match self {
            Self::AnyName { .. } | Self::NsName { .. } => true,
            Self::Name { .. } => false,
            Self::Choice(all) => all.iter().any(Self::is_infinite),
        }
    }

    /// The one name it holds, when it is a single name.
    pub(crate) fn single(&self) -> Option<(&str, &str)> {
        match self {
            Self::Name { ns, local } => Some((ns, local)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(ns: &str, local: &str) -> NameClass {
        NameClass::Name { ns: ns.into(), local: local.into() }
    }

    #[test]
    fn contains_and_overlaps() {
        let any_but_a = NameClass::AnyName { except: Some(Box::new(name("", "a"))) };
        assert!(!any_but_a.contains("", "a") && any_but_a.contains("", "b"));
        assert!(!any_but_a.overlaps(&name("", "a")) && any_but_a.overlaps(&name("", "b")));
        let ns = NameClass::NsName { ns: "u".into(), except: Some(Box::new(name("u", "x"))) };
        assert!(ns.contains("u", "y") && !ns.contains("u", "x") && !ns.contains("v", "y"));
        assert!(ns.overlaps(&any_but_a) && !ns.overlaps(&name("u", "x")));
        assert!(!NameClass::NsName { ns: "u".into(), except: None }.overlaps(&NameClass::NsName { ns: "v".into(), except: None }));
        assert!(NameClass::AnyName { except: None }.overlaps(&NameClass::AnyName { except: None }));
        assert!(NameClass::Choice(vec![name("", "a"), name("", "b")]).overlaps(&name("", "b")));
    }
}
