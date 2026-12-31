impl ::core::default::Default for CrabsdenJsonValue {
    fn default() -> Self {
        Self::Null
    }
}

impl CrabsdenJsonValue {
    pub fn take(&mut self) -> Self {
        ::core::mem::replace(self, Self::Null)
    }

    pub fn get_mut<I>(&mut self, key: I) -> Option<&mut Self>
    where
        Self: CrabsdenJsonMutable<I>,
    {
        self.json_lookup_mut(key)
    }
}

pub trait CrabsdenJsonMutable<I> {
    fn json_lookup_mut(&mut self, key: I) -> Option<&mut Self>;
}

impl CrabsdenJsonMutable<usize> for CrabsdenJsonValue {
    fn json_lookup_mut(&mut self, key: usize) -> Option<&mut Self> {
        match self {
            Self::Array(list) => list.get_mut(key),
            _ => None,
        }
    }
}

impl CrabsdenJsonMutable<&str> for CrabsdenJsonValue {
    fn json_lookup_mut(&mut self, key: &str) -> Option<&mut Self> {
        match self {
            Self::Object(map) => map.get_mut(key),
            _ => None,
        }
    }
}
