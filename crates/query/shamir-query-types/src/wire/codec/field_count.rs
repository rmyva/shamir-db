use serde::ser::{Error as _, SerializeStruct, Serializer};

pub fn indexed_struct_field_count(fields: &[(&'static str, bool)]) -> usize {
    fields.iter().filter(|(_, included)| *included).count()
}

pub struct IndexedStructState<'a, S> {
    state: S,
    fields: &'a [(&'static str, bool)],
    current_index: usize,
    writes: usize,
}

impl<S: SerializeStruct> SerializeStruct for IndexedStructState<'_, S> {
    type Ok = S::Ok;
    type Error = S::Error;

    fn serialize_field<T: serde::Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        let (expected, included) = self.fields[self.current_index];
        if !included || key != expected || self.writes != 0 {
            return Err(S::Error::custom(
                "indexed struct closure wrote an unexpected field",
            ));
        }
        self.writes += 1;
        self.state.serialize_field(key, value)
    }

    fn skip_field(&mut self, _: &'static str) -> Result<(), Self::Error> {
        Err(S::Error::custom(
            "indexed struct closure must not skip fields",
        ))
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.state.end()
    }
}

/// `fields` must list every declaration field in order; pass `false` for skippable fields omitted
/// from serialization. The closure must write each included field exactly once.
pub fn serialize_indexed_struct<S, F>(
    serializer: S,
    name: &'static str,
    fields: &[(&'static str, bool)],
    mut serialize_field: F,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    F: FnMut(&mut IndexedStructState<'_, S::SerializeStruct>, usize) -> Result<(), S::Error>,
{
    let mut state = IndexedStructState {
        state: serializer.serialize_struct(name, indexed_struct_field_count(fields))?,
        fields,
        current_index: 0,
        writes: 0,
    };
    for (index, (field, included)) in fields.iter().enumerate() {
        state.current_index = index;
        state.writes = 0;
        if *included {
            serialize_field(&mut state, index)?;
            if state.writes != 1 {
                return Err(S::Error::custom(
                    "indexed struct closure omitted an included field",
                ));
            }
        } else {
            state.state.skip_field(field)?;
        }
    }
    state.state.end()
}
