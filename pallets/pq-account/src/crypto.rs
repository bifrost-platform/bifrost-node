//! Signature schemes and their verification (RustCrypto `ml-dsa` 0.1.3, `slh-dsa` 0.2.0).
//!
//! Every scheme is used in its pure mode with an empty context string: the domain separation
//! lives in the signed message (`POP_DOMAIN`, `AUTH_DOMAIN`), not in the FIPS context.

use crate::PqScheme;

impl PqScheme {
	/// Exact encoded public key length.
	pub const fn public_key_len(self) -> usize {
		match self {
			PqScheme::MlDsa65 => 1_952,
			PqScheme::SlhDsaSha2_192s => 48,
		}
	}

	/// Exact encoded signature length.
	pub const fn signature_len(self) -> usize {
		match self {
			PqScheme::MlDsa65 => 3_309,
			PqScheme::SlhDsaSha2_192s => 16_224,
		}
	}

	/// Verifies `sig` over `msg` under `public`. Malformed keys or signatures verify as `false`.
	pub fn verify(self, public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
		match self {
			PqScheme::MlDsa65 => {
				use ml_dsa::{
					EncodedSignature, EncodedVerifyingKey, MlDsa65, Signature, VerifyingKey,
				};
				let Ok(pk) = EncodedVerifyingKey::<MlDsa65>::try_from(public) else { return false };
				let vk = VerifyingKey::<MlDsa65>::decode(&pk);
				let Ok(sig) = EncodedSignature::<MlDsa65>::try_from(sig) else { return false };
				let Some(sig) = Signature::<MlDsa65>::decode(&sig) else { return false };
				vk.verify_with_context(msg, &[], &sig)
			},
			PqScheme::SlhDsaSha2_192s => {
				use slh_dsa::{Sha2_192s, Signature, VerifyingKey};
				let Ok(vk) = VerifyingKey::<Sha2_192s>::try_from(public) else { return false };
				let Ok(sig) = Signature::<Sha2_192s>::try_from(sig) else { return false };
				vk.try_verify_with_context(msg, &[], &sig).is_ok()
			},
		}
	}
}
