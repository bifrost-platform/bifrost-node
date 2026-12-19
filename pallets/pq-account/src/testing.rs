//! Key pairs for unit tests and benchmarks.

use crate::PqScheme;
use alloc::vec::Vec;

/// A real PQ key pair. Signing runs inside the runtime too, so benchmarks can sign the
/// messages they submit.
pub enum TestKey {
	Ml(ml_dsa::SigningKey<ml_dsa::MlDsa65>),
	Slh(slh_dsa::SigningKey<slh_dsa::Sha2_192s>),
}

impl TestKey {
	pub fn ml(seed: u8) -> Self {
		TestKey::Ml(ml_dsa::SigningKey::<ml_dsa::MlDsa65>::from_seed(&[seed; 32].into()))
	}

	pub fn slh(seed: u8) -> Self {
		TestKey::Slh(slh_dsa::SigningKey::<slh_dsa::Sha2_192s>::slh_keygen_internal(
			&[seed; 24],
			&[seed ^ 0x5a; 24],
			&[seed ^ 0xa5; 24],
		))
	}

	pub fn scheme(&self) -> PqScheme {
		match self {
			TestKey::Ml(_) => PqScheme::MlDsa65,
			TestKey::Slh(_) => PqScheme::SlhDsaSha2_192s,
		}
	}

	pub fn public(&self) -> Vec<u8> {
		match self {
			TestKey::Ml(sk) => sk.expanded_key().verifying_key().encode().to_vec(),
			TestKey::Slh(sk) => {
				let vk: &slh_dsa::VerifyingKey<slh_dsa::Sha2_192s> = sk.as_ref();
				vk.to_bytes().to_vec()
			},
		}
	}

	pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
		match self {
			TestKey::Ml(sk) =>
				sk.expanded_key().sign_deterministic(msg, &[]).unwrap().encode().to_vec(),
			TestKey::Slh(sk) =>
				sk.try_sign_with_context(msg, &[], None).unwrap().to_bytes().to_vec(),
		}
	}
}
