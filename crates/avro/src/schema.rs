//! The schema of a file: the types of the specification's "Schema Declaration".

use std::collections::HashMap;

use xmlcraft_json_syntax::{Data, Value};

use crate::MAX_DEPTH;

#[derive(Debug)]
pub(crate) enum Type {
    Null,
    Boolean,
    Int,
    Long,
    Float,
    Double,
    Bytes,
    String,
    Array(Box<Type>),
    Map(Box<Type>),
    Union(Vec<Type>),
    /// A record, enum or fixed, by its place in [`Schema::named`]; a record may hold itself.
    Named(usize),
}

#[derive(Debug)]
pub(crate) enum Named {
    Record { fields: Vec<(String, Type)> },
    Enum { symbols: Vec<String> },
    Fixed { size: usize },
}

#[derive(Debug)]
pub(crate) struct Schema {
    pub root: Type,
    named: Vec<(String, Named)>,
}

impl Schema {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let mut reader = SchemaReader { named: Vec::new(), names: HashMap::new() };
        let root = reader.type_of(value, "", 0)?;
        Ok(Self { root, named: reader.named })
    }

    pub fn named(&self, index: usize) -> Result<&Named, String> {
        self.named.get(index).map(|(_, named)| named).ok_or_else(|| "the schema is incomplete".to_owned())
    }

    /// The name of a union's branch, as the JSON encoding writes it.
    pub fn branch_name<'a>(&'a self, branch: &Type) -> &'a str {
        match branch {
            Type::Null => "null",
            Type::Boolean => "boolean",
            Type::Int => "int",
            Type::Long => "long",
            Type::Float => "float",
            Type::Double => "double",
            Type::Bytes => "bytes",
            Type::String => "string",
            Type::Array(_) => "array",
            Type::Map(_) => "map",
            Type::Union(_) => "union",
            Type::Named(index) => self.named.get(*index).map_or("?", |(name, _)| name),
        }
    }
}

struct SchemaReader {
    named: Vec<(String, Named)>,
    names: HashMap<String, usize>,
}

fn string_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    match value.get(key).map(|v| &v.data) {
        Some(Data::String(s)) => Some(s),
        _ => None,
    }
}

fn list_of<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match value.get(key).map(|v| &v.data) {
        Some(Data::Array(items)) => Ok(items),
        _ => Err(format!("the schema needs a list \"{key}\"")),
    }
}

impl SchemaReader {
    fn type_of(&mut self, value: &Value, namespace: &str, depth: usize) -> Result<Type, String> {
        if depth > MAX_DEPTH {
            return Err("the schema nests too deeply".to_owned());
        }
        let deeper = depth.saturating_add(1);
        match &value.data {
            Data::String(name) => self.reference(name, namespace),
            Data::Array(branches) => {
                let mut types = Vec::new();
                for branch in branches {
                    if matches!(branch.data, Data::Array(_)) {
                        return Err("a union holds a union".to_owned());
                    }
                    types.push(self.type_of(branch, namespace, deeper)?);
                }
                if types.is_empty() {
                    return Err("a union has no branch".to_owned());
                }
                Ok(Type::Union(types))
            }
            Data::Object(_) => {
                let kind = value.get("type").ok_or("a type of the schema has no \"type\"")?;
                let Data::String(kind) = &kind.data else { return self.type_of(kind, namespace, deeper) };
                match kind.as_str() {
                    "record" | "error" => {
                        let (index, inner) = self.declare(value, namespace)?;
                        let mut fields: Vec<(String, Type)> = Vec::new();
                        let mut seen = std::collections::HashSet::new();
                        for field in list_of(value, "fields")? {
                            let name = string_of(field, "name").ok_or("a field has no name")?;
                            if !seen.insert(name) {
                                return Err(format!("the field {name} is declared twice"));
                            }
                            let of = field.get("type").ok_or_else(|| format!("the field {name} has no type"))?;
                            fields.push((name.to_owned(), self.type_of(of, &inner, deeper)?));
                        }
                        self.define(index, Named::Record { fields });
                        Ok(Type::Named(index))
                    }
                    "enum" => {
                        let (index, _) = self.declare(value, namespace)?;
                        let symbols = list_of(value, "symbols")?
                            .iter()
                            .map(|s| match &s.data {
                                Data::String(s) => Ok(s.clone()),
                                _ => Err("a symbol of an enum is not a string".to_owned()),
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        self.define(index, Named::Enum { symbols });
                        Ok(Type::Named(index))
                    }
                    "fixed" => {
                        let (index, _) = self.declare(value, namespace)?;
                        let size = match value.get("size").map(|v| &v.data) {
                            Some(Data::Number(n)) => n.parse::<usize>().ok().filter(|n| *n <= crate::MAX_BLOCK),
                            _ => None,
                        }
                        .ok_or("a fixed needs a size")?;
                        self.define(index, Named::Fixed { size });
                        Ok(Type::Named(index))
                    }
                    "array" => Ok(Type::Array(Box::new(self.type_of(value.get("items").ok_or("an array needs \"items\"")?, namespace, deeper)?))),
                    "map" => Ok(Type::Map(Box::new(self.type_of(value.get("values").ok_or("a map needs \"values\"")?, namespace, deeper)?))),
                    other => self.reference(other, namespace),
                }
            }
            _ => Err("a type of the schema is a name, an object or a list".to_owned()),
        }
    }

    /// A place for a named type, so that its own fields can name it; the namespace inside it.
    fn declare(&mut self, value: &Value, namespace: &str) -> Result<(usize, String), String> {
        let name = string_of(value, "name").filter(|n| !n.is_empty()).ok_or("a named type has no name")?;
        let full = if name.contains('.') {
            name.to_owned()
        } else {
            match string_of(value, "namespace").unwrap_or(namespace) {
                "" => name.to_owned(),
                space => format!("{space}.{name}"),
            }
        };
        let index = self.named.len();
        if self.names.insert(full.clone(), index).is_some() {
            return Err(format!("the type {full} is declared twice"));
        }
        let inner = full.rsplit_once('.').map_or("", |(space, _)| space).to_owned();
        self.named.push((full, Named::Record { fields: Vec::new() }));
        Ok((index, inner))
    }

    fn define(&mut self, index: usize, named: Named) {
        if let Some(entry) = self.named.get_mut(index) {
            entry.1 = named;
        }
    }

    fn reference(&self, name: &str, namespace: &str) -> Result<Type, String> {
        Ok(match name {
            "null" => Type::Null,
            "boolean" => Type::Boolean,
            "int" => Type::Int,
            "long" => Type::Long,
            "float" => Type::Float,
            "double" => Type::Double,
            "bytes" => Type::Bytes,
            "string" => Type::String,
            _ => {
                let inside = (!name.contains('.') && !namespace.is_empty()).then(|| format!("{namespace}.{name}"));
                let index = inside.and_then(|n| self.names.get(&n)).or_else(|| self.names.get(name));
                Type::Named(*index.ok_or_else(|| format!("the schema names the type {name}, which it does not declare before"))?)
            }
        })
    }
}
