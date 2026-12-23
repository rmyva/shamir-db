use std::sync::Arc;

use napi::bindgen_prelude::*;
use napi::threadsafe_function::ThreadsafeFunction;
use zeroize::Zeroizing;

use shamir_client as core;

/// The caller's `sign`: the bytes in, a promise of the signature out.
type SignCallback = ThreadsafeFunction<Buffer, Promise<Buffer>, Buffer, Status, false>;

struct JsSigner {
    public_key: [u8; 32],
    sign: SignCallback,
}

impl core::CredentialSigner for JsSigner {
    fn public_key(&self) -> [u8; 32] {
        self.public_key
    }

    fn sign<'a>(&'a self, message: &'a [u8]) -> core::SignFuture<'a> {
        let message = Buffer::from(message.to_vec());
        Box::pin(async move {
            // A throw and a rejection both come back as the error.
            let signature = self.sign.call_async_catch(message).await?.await?;
            <[u8; 64]>::try_from(signature.as_ref())
                .map_err(|_| core::SignerError::from("the signature must be 64 bytes"))
        })
    }
}

/// The credential of a key login: the seed, or a public key and `sign`.
pub(super) fn credential(
    seed: Option<Zeroizing<[u8; 32]>>,
    public_key: Option<Buffer>,
    sign: Option<SignCallback>,
) -> Result<core::CredentialKey> {
    match (seed, public_key, sign) {
        (Some(seed), None, None) => Ok(core::CredentialKey::from_seed(*seed)),
        (None, Some(public_key), Some(sign)) => {
            let public_key = <[u8; 32]>::try_from(public_key.as_ref())
                .map_err(|_| Error::from_reason("publicKey must be 32 bytes"))?;
            Ok(core::CredentialKey::from_signer(Arc::new(JsSigner {
                public_key,
                sign,
            })))
        }
        _ => Err(Error::from_reason(
            "give privateKey, or publicKey and sign, not both",
        )),
    }
}
