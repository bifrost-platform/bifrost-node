//! Weights for `pallet_pq_account`.
//!
//! shortcut: hand-written placeholders, not benchmarked — replace with `frame-omni-bencher`
//! output before testnet. The signature cost is a deliberate over-estimate: 2 ms per verify
//! against a measured worst case of ~1.27 ms (SLH-DSA-SHA2-192s in Wasm, M3 Pro) and ~0.24 ms
//! (ML-DSA-65).

use core::marker::PhantomData;
use frame_support::{traits::Get, weights::Weight};

/// Upper bound for one PQ signature verification inside the runtime.
const VERIFY: u64 = 2_000_000_000;
/// Fixed overhead per call (decoding, hashing the messages).
const BASE: u64 = 50_000_000;
/// Proof size of one stored public key (largest scheme) plus trie overhead.
const PUBLIC_KEY_PROOF: u64 = 2_100;
/// Proof size of the account header plus trie overhead.
const HEADER_PROOF: u64 = 200;

pub trait WeightInfo {
	fn register_pq_keys(n: u32) -> Weight;
	fn set_pq_key() -> Weight;
	fn remove_pq_key() -> Weight;
	fn set_scheme_status() -> Weight;
}

pub struct SubstrateWeight<T>(PhantomData<T>);

impl<T: frame_system::Config> WeightInfo for SubstrateWeight<T> {
	/// Reads: header, `DisabledSchemes`, genesis hash, payer + charge receiver.
	/// Writes: header, `n` public keys, payer + charge receiver.
	fn register_pq_keys(n: u32) -> Weight {
		let n = n as u64;
		Weight::from_parts(BASE + n * VERIFY, HEADER_PROOF + 1_000)
			.saturating_add(T::DbWeight::get().reads(5))
			.saturating_add(T::DbWeight::get().writes(3 + n))
	}

	/// Reads: header, auth public key, `DisabledSchemes`, genesis hash, payer + charge receiver.
	/// Writes: header, public key, payer + charge receiver. Verifies `auth_sig` and the PoP.
	fn set_pq_key() -> Weight {
		Weight::from_parts(BASE + 2 * VERIFY, HEADER_PROOF + PUBLIC_KEY_PROOF + 1_000)
			.saturating_add(T::DbWeight::get().reads(6))
			.saturating_add(T::DbWeight::get().writes(4))
	}

	/// Reads: header, auth public key, `DisabledSchemes`, genesis hash.
	/// Writes: header, public key. Verifies `auth_sig`.
	fn remove_pq_key() -> Weight {
		Weight::from_parts(BASE + VERIFY, HEADER_PROOF + PUBLIC_KEY_PROOF + 500)
			.saturating_add(T::DbWeight::get().reads(4))
			.saturating_add(T::DbWeight::get().writes(2))
	}

	fn set_scheme_status() -> Weight {
		Weight::from_parts(BASE, 100)
			.saturating_add(T::DbWeight::get().reads(1))
			.saturating_add(T::DbWeight::get().writes(1))
	}
}

impl WeightInfo for () {
	fn register_pq_keys(n: u32) -> Weight {
		Weight::from_parts(BASE + n as u64 * VERIFY, HEADER_PROOF + 1_000)
	}
	fn set_pq_key() -> Weight {
		Weight::from_parts(BASE + 2 * VERIFY, HEADER_PROOF + PUBLIC_KEY_PROOF + 1_000)
	}
	fn remove_pq_key() -> Weight {
		Weight::from_parts(BASE + VERIFY, HEADER_PROOF + PUBLIC_KEY_PROOF + 500)
	}
	fn set_scheme_status() -> Weight {
		Weight::from_parts(BASE, 100)
	}
}
