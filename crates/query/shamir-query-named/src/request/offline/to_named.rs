//! From the builders to the JSON text.

use std::rc::Rc;

use shamir_query_builder::batch::offline::Draft;
use shamir_query_builder::OfflineRequest;

use super::raise::{Raising, Spelling};
use crate::json::clip;
use crate::request::parse;
use crate::tables::tables;
use crate::{NamedError, NamedErrorKind};

/// Whether the operations of a request run that the server runs only when they
/// are confirmed: `drop_*`, `chmod`, `grant_role` and their like.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Confirm {
    /// The server refuses them with `hmac_required`.
    #[default]
    No,
    /// Each of them, at every depth, gets the word `confirm`, which mcp-jack
    /// takes in the place of a tag.
    Yes,
}

/// The named form of any request: the JSON text a mcp-jack client sends as
/// `arguments` of the tool `request`.
///
/// `request` is an [`OfflineRequest`] with a batch or a cursor over the scopes of
/// [`OfflineNames`](crate::OfflineNames), or any other `DbRequest`. No field id
/// and no tag gets into the text: a tag the builder was given is taken off.
///
/// What the named form refuses is refused here, with its place, and so is what
/// it would read as something else.
///
/// ```ignore
/// let names = OfflineNames::new();
/// let main = names.repo("main");
/// let mut batch = names.batch();
/// batch.try_query("adults", Query::from("users").with_scope(main).where_gt("age", 18))?;
/// let request = OfflineRequest::execute("shop", batch)?;
/// let arguments = to_named_request(request, Confirm::No)?;
/// ```
pub fn to_named_request(
    request: impl Into<OfflineRequest>,
    confirm: Confirm,
) -> Result<String, NamedError> {
    let draft = request.into().into_draft();
    let draft =
        draft.map_err(|error| NamedError::new(NamedErrorKind::Shape, "$", error.to_string()))?;
    let fields = Fields(&draft);
    let raising = Raising::new(tables()?, &fields, confirm);
    let text = raising.request(draft.wire(), draft.names())?;
    // The rules of the form are those of its reader. By now they concern what the
    // caller wrote: an alias that is a number, a name no dictionary takes.
    parse(&text)?;
    String::from_utf8(text)
        .map_err(|error| NamedError::new(NamedErrorKind::Internal, "$", error.to_string()))
}

/// The dictionary of the draft.
struct Fields<'d>(&'d Draft);

impl Spelling for Fields<'_> {
    fn name(&self, repo: &str, id: u64) -> Result<Rc<str>, String> {
        match self.0.field(id) {
            Some((known, name)) if &*known == repo => Ok(name),
            Some((known, name)) => Err(format!(
                "the field {:?} is of the scope of repository {:?}, and it stands in an \
                 operation on {:?}: take the scope of that one",
                clip(&name),
                clip(&known),
                clip(repo)
            )),
            None => Err(
                "a field of no scope of this `OfflineNames`: every field name of a request goes \
                 through the scopes of the one its batch is of"
                    .to_owned(),
            ),
        }
    }
}
