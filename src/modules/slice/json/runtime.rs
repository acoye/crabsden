/// An owned tree for JSON values with ordinary finite numbers and sorted
/// object keys. Build the tree on the caller's side of the parsing boundary.
#[derive(Clone, PartialEq, Eq)]
pub enum CrabsdenJsonValue {
    Null,
    Bool(bool),
    Number(CrabsdenJsonNumber),
    String(String),
    Array(Vec<CrabsdenJsonValue>),
    Object(::std::collections::BTreeMap<String, CrabsdenJsonValue>),
}

#[derive(Clone, Copy, PartialEq)]
enum CrabsdenJsonRepr {
    Unsigned(u64),
    Negative(i64),
    Float(f64),
}

#[derive(Clone, Copy, PartialEq)]
pub struct CrabsdenJsonNumber(CrabsdenJsonRepr);

// All float construction goes through the finite check below.
impl Eq for CrabsdenJsonNumber {}

impl From<u64> for CrabsdenJsonNumber {
    fn from(value: u64) -> Self {
        Self(CrabsdenJsonRepr::Unsigned(value))
    }
}

impl From<i64> for CrabsdenJsonNumber {
    fn from(value: i64) -> Self {
        if value < 0 {
            Self(CrabsdenJsonRepr::Negative(value))
        } else {
            Self(CrabsdenJsonRepr::Unsigned(value as u64))
        }
    }
}

impl CrabsdenJsonNumber {
    pub fn from_f64(value: f64) -> Option<Self> {
        if value.is_finite() {
            Some(Self(CrabsdenJsonRepr::Float(value)))
        } else {
            None
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self.0 {
            CrabsdenJsonRepr::Unsigned(n) => Some(n),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self.0 {
            CrabsdenJsonRepr::Unsigned(n) => i64::try_from(n).ok(),
            CrabsdenJsonRepr::Negative(n) => Some(n),
            CrabsdenJsonRepr::Float(_) => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        Some(match self.0 {
            CrabsdenJsonRepr::Unsigned(n) => n as f64,
            CrabsdenJsonRepr::Negative(n) => n as f64,
            CrabsdenJsonRepr::Float(n) => n,
        })
    }

    pub fn is_u64(&self) -> bool {
        self.as_u64().is_some()
    }
    pub fn is_i64(&self) -> bool {
        self.as_i64().is_some()
    }
    pub fn is_f64(&self) -> bool {
        matches!(self.0, CrabsdenJsonRepr::Float(_))
    }
}

impl CrabsdenJsonValue {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
    pub fn is_boolean(&self) -> bool {
        self.as_bool().is_some()
    }
    pub fn is_string(&self) -> bool {
        self.as_str().is_some()
    }
    pub fn is_number(&self) -> bool {
        self.as_number().is_some()
    }
    pub fn is_array(&self) -> bool {
        self.as_array().is_some()
    }
    pub fn is_object(&self) -> bool {
        self.as_object().is_some()
    }
    pub fn is_u64(&self) -> bool {
        self.as_u64().is_some()
    }
    pub fn is_i64(&self) -> bool {
        self.as_i64().is_some()
    }
    pub fn is_f64(&self) -> bool {
        self.as_number().is_some_and(CrabsdenJsonNumber::is_f64)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
    pub fn as_number(&self) -> Option<&CrabsdenJsonNumber> {
        match self {
            Self::Number(n) => Some(n),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&Vec<Self>> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_object(&self) -> Option<&::std::collections::BTreeMap<String, Self>> {
        match self {
            Self::Object(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_u64(&self) -> Option<u64> {
        self.as_number()?.as_u64()
    }
    pub fn as_i64(&self) -> Option<i64> {
        self.as_number()?.as_i64()
    }
    pub fn as_f64(&self) -> Option<f64> {
        self.as_number()?.as_f64()
    }

    pub fn pointer(&self, path: &str) -> Option<&Self> {
        if path.is_empty() {
            return Some(self);
        }
        let mut current = self;
        for token in path.strip_prefix('/')?.split('/') {
            let key = token.replace("~1", "/").replace("~0", "~");
            current = match current {
                Self::Object(map) => map.get(key.as_str())?,
                Self::Array(list) => {
                    if key.starts_with('+') || (key.starts_with('0') && key.len() > 1) {
                        return None;
                    }
                    list.get(key.parse::<usize>().ok()?)?
                }
                _ => return None,
            };
        }
        Some(current)
    }
    pub fn get<I>(&self, key: I) -> Option<&Self>
    where
        Self: CrabsdenJsonLookup<I>,
    {
        self.json_lookup(key)
    }
}

pub trait CrabsdenJsonLookup<I> {
    fn json_lookup(&self, key: I) -> Option<&Self>;
}

impl CrabsdenJsonLookup<&str> for CrabsdenJsonValue {
    fn json_lookup(&self, key: &str) -> Option<&Self> {
        self.as_object()?.get(key)
    }
}
impl CrabsdenJsonLookup<usize> for CrabsdenJsonValue {
    fn json_lookup(&self, index: usize) -> Option<&Self> {
        self.as_array()?.get(index)
    }
}
impl ::std::ops::Index<&str> for CrabsdenJsonValue {
    type Output = Self;
    fn index(&self, key: &str) -> &Self {
        self.get(key).unwrap_or(&Self::Null)
    }
}
impl ::std::ops::Index<usize> for CrabsdenJsonValue {
    type Output = Self;
    fn index(&self, index: usize) -> &Self {
        self.get(index).unwrap_or(&Self::Null)
    }
}
impl ::std::ops::IndexMut<&str> for CrabsdenJsonValue {
    fn index_mut(&mut self, key: &str) -> &mut Self {
        if let Self::Null = self {
            *self = Self::Object(::std::collections::BTreeMap::new());
        }
        match self {
            Self::Object(map) => map.entry(String::from(key)).or_insert(Self::Null),
            _ => panic!("cannot access a key in a non-object JSON value"),
        }
    }
}
impl PartialEq<&str> for CrabsdenJsonValue {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == Some(*other)
    }
}
