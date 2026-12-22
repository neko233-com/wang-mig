//! Proof that reflected construction can initialize every declared slot.
//! Do not publish classes containing missing owners or opaque machine zeros.
use crate::checker::StructDef;
use crate::Type;
use std::fmt;

#[derive(Debug, Clone, Copy)]
pub enum FieldDefault {
    Bool,
    SignedZero,
    UnsignedZero,
    FloatZero,
    EmptyString,
    JsonNull,
    Array,
    List,
    Map,
    Set,
    Queue,
    NullPtr,
    DynamicNil,
}

impl FieldDefault {
    pub(crate) fn check(ty: &Type) -> Option<Self> {
        Some(match ty {
            Type::Bool => Self::Bool,
            Type::Int(_) => Self::SignedZero,
            Type::UInt(_) => Self::UnsignedZero,
            Type::Float(_) => Self::FloatZero,
            Type::Str => Self::EmptyString,
            Type::Json => Self::JsonNull,
            Type::Array(_) => Self::Array,
            Type::List(_) | Type::ReadOnlyList(_) => Self::List,
            Type::Map(..) | Type::ReadOnlyMap(..) => Self::Map,
            Type::Set(_) | Type::ReadOnlySet(_) => Self::Set,
            Type::Queue(_) => Self::Queue,
            // A raw FFI pointer, unlike a class/owner, explicitly permits 0.
            Type::Ptr => Self::NullPtr,
            Type::Any => Self::DynamicNil,
            _ => return None,
        })
    }
}

#[derive(Debug)]
pub enum ConstructorError {
    UnknownClass(String),
    AmbiguousClass(String),
    ValueStruct,
    GenericClass(String),
    RequiredField {
        class: String,
        field: String,
        ty: Type,
    },
}

impl fmt::Display for ConstructorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownClass(name) => write!(f, "unknown type `{name}`"),
            Self::AmbiguousClass(name) => write!(
                f, "ambiguous class name `{name}` in Reflect.New; construct the class explicitly using its import alias"
            ),
            Self::ValueStruct => write!(f, "Reflect.New cannot construct a value struct"),
            Self::GenericClass(name) => {
                write!(f, "Reflect.New requires a concrete class; use explicit construction for `{name}`")
            }
            Self::RequiredField { class, field, ty } => write!(
                f, "Reflect.New cannot initialize `{class}.{field}` of type `{ty}`; construct `{class}` with explicit fields"
            ),
        }
    }
}

pub struct DefaultConstructor<'a> {
    definition: &'a StructDef,
}

impl<'a> DefaultConstructor<'a> {
    pub fn resolve(
        target: &str,
        definitions: impl Iterator<Item = &'a StructDef> + Clone,
    ) -> Result<Self, ConstructorError> {
        // Match the class table's declarations, not its incidental sort order.
        // An instantiated template is not a second source declaration.
        let mut classes = definitions
            .clone()
            .filter(|def| !def.is_value && def.generic_instance.is_none() && def.name == target);
        let definition = classes.next().ok_or_else(|| {
            if definitions
                .into_iter()
                .any(|def| def.is_value && def.name == target)
            {
                ConstructorError::ValueStruct
            } else {
                ConstructorError::UnknownClass(target.into())
            }
        })?;
        if classes.any(|other| other.key != definition.key) {
            return Err(ConstructorError::AmbiguousClass(target.into()));
        }
        if !definition.type_params.is_empty() {
            return Err(ConstructorError::GenericClass(target.into()));
        }
        for (field, ty, _) in &definition.fields {
            if FieldDefault::check(ty).is_none() {
                return Err(ConstructorError::RequiredField {
                    class: target.into(),
                    field: field.clone(),
                    ty: ty.clone(),
                });
            }
        }
        Ok(Self { definition })
    }

    pub fn definition(&self) -> &'a StructDef {
        self.definition
    }

    pub fn fields(&self) -> impl Iterator<Item = (&str, &Type, FieldDefault)> {
        self.definition.fields.iter().map(|(name, ty, _)| {
            (
                name.as_str(),
                ty,
                FieldDefault::check(ty).expect("checked default field"),
            )
        })
    }
}
