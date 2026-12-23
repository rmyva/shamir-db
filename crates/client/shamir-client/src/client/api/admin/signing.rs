//! The session key tags what the server confirms by HMAC: destructive batch
//! operations and the account-flag requests. The key never leaves the client.

use shamir_connect::common::crypto::derive_session_hmac_key;
use shamir_query_builder::batch::TryIntoBatchOp;
use shamir_query_builder::ddl;
use shamir_query_builder::write::BuilderError;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::hmac::{canonical_db_request, compute_tag_hex, sign_batch_op};
use shamir_query_types::wire::DbRequest;
use zeroize::Zeroizing;

use crate::client::Client;
use crate::error::ClientError;

/// What [`Client::sign_op`] tags: a [`BatchOp`], or the builder of a gated one,
/// which then needs no `.hmac(..)` of its own.
pub trait Signable {
    /// The operation before it is tagged.
    fn into_unsigned_op(self) -> Result<BatchOp, BuilderError>;
}

impl Signable for BatchOp {
    fn into_unsigned_op(self) -> Result<BatchOp, BuilderError> {
        Ok(self)
    }
}

macro_rules! signable_builders {
    ($($builder:ident),+ $(,)?) => {$(
        impl Signable for ddl::$builder {
            fn into_unsigned_op(self) -> Result<BatchOp, BuilderError> {
                // A builder refuses to finish without a tag; signing replaces this one.
                self.hmac(String::new()).try_into_batch_op()
            }
        }
    )+};
}

signable_builders!(
    AddGroupMember,
    ChgrpBuilder,
    Chmod,
    Chown,
    CommitMig,
    CreateFunction,
    CreateGroup,
    CreateUser,
    CreateValidator,
    DropDb,
    DropFunction,
    DropGroup,
    DropIndex,
    DropPublication,
    DropReplicationProfile,
    DropRepo,
    DropSubscription,
    DropTable,
    DropUser,
    DropValidator_,
    GrantRole,
    PurgeHistory,
    RemoveGroupMember,
    RenameGroup,
    RevokeRole,
    RollbackMig,
    SetRetention,
    StartMigration,
);

impl Client {
    /// Tag a destructive operation for `db` (the database its batch runs on)
    /// with this session's key. Operations nested in a sub-batch or a loop
    /// body are tagged too; an operation the server cannot gate is returned
    /// unchanged. The tag holds for this session only.
    pub fn sign_op(&self, db: &str, op: impl Signable) -> Result<BatchOp, ClientError> {
        let mut op = op
            .into_unsigned_op()
            .map_err(|e| ClientError::Protocol(format!("sign: {e}")))?;
        sign_batch_op(&self.session_hmac_key(), db, &mut op)
            .map_err(|e| ClientError::Protocol(format!("sign: {e:?}")))?;
        Ok(op)
    }

    /// The hex tag of `canonical` under this session's key, for a destructive
    /// operation built outside [`Client::sign_op`].
    pub fn hmac_tag_hex(&self, canonical: &[u8]) -> String {
        compute_tag_hex(&self.session_hmac_key(), canonical)
    }

    /// Tag of an HMAC-bearing top-level request.
    pub(super) fn request_tag(&self, request: &DbRequest) -> Result<String, ClientError> {
        let canonical = canonical_db_request(request)
            .map_err(|e| ClientError::Protocol(format!("canonical request failed: {e:?}")))?;
        Ok(compute_tag_hex(&self.session_hmac_key(), &canonical))
    }

    fn session_hmac_key(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(derive_session_hmac_key(&self.internal_identity))
    }
}
