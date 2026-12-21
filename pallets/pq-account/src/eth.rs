//! PQ transactions sent through `eth_sendRawTransaction`.
//!
//! A wallet sends the envelope `PQ_TX_TYPE ‖ RLP([chainId, nonce, maxPriorityFeePerGas,
//! maxFeePerGas, gasLimit, to, value, data, accessList, from, scheme, pqSignature])`, where `to` is
//! empty for a contract creation and `scheme` is the [`PqScheme`] id. The Routine key of `scheme`
//! signs [`signing_message`]. A new PQ account's first transactions append a 13th item, its public
//! key of `scheme` ([`crate::pq_address`] of which is `from`). The signature covers it too, so no
//! one else can add it and make the sender pay for its bytes; it does not change the record or its
//! hash.
//!
//! The node turns the envelope into [`crate::Call::transact`]. Its block record is the EIP-1559
//! transaction with the same fields and the signature [`record_signature`]: `v = 0`,
//! `r = PQ_RECORD_TAG ‖ scheme ‖ from`, `s = 1`. The record's EIP-1559 hash is the transaction
//! hash everywhere (pool, block, receipt). The PQ signature itself stays in the extrinsic.
//!
//! The envelope and record layouts are frozen for type `0x50`; a change needs a new type.

use crate::{PqPublicKey, PqScheme, PqSignature};
use alloc::vec::Vec;
use ethereum::{eip1559::TransactionSignature, EIP1559Transaction, TransactionV3};
use parity_scale_codec::{Decode, Encode};
use rlp::{Rlp, RlpStream};
use sp_core::{H160, H256};

/// Type byte of the envelope.
pub const PQ_TX_TYPE: u8 = 0x50;
/// Domain tag of the message a Routine key signs for an envelope.
pub const ETH_TX_DOMAIN: &[u8] = b"bifrost/pq-account/eth-tx/v1";
/// Domain tag of a message verified by the precompile's `verify`.
pub const MSG_DOMAIN: &[u8] = b"bifrost/pq-account/msg/v1";
/// First 11 bytes of a block record's `r`. No ECDSA transaction may carry it (the runtime refuses
/// one), so a record with it is always a PQ transaction.
pub const PQ_RECORD_TAG: [u8; 11] = *b"bifrost-pq1";

/// Decodes an envelope into its block record, PQ signature and attached public key. `None` if
/// it is malformed; the signature and key are checked later, when the extrinsic is validated.
pub fn decode_envelope(
	bytes: &[u8],
) -> Option<(EIP1559Transaction, PqSignature, Option<PqPublicKey>)> {
	let (&PQ_TX_TYPE, payload) = bytes.split_first()? else { return None };
	let rlp = Rlp::new(payload);
	let items = rlp.item_count().ok()?;
	if !matches!(items, 12 | 13) || rlp.payload_info().ok()?.total() != payload.len() {
		return None;
	}
	let public = match items {
		13 => Some(rlp.val_at::<Vec<u8>>(12).ok()?.try_into().ok()?),
		_ => None,
	};
	let from: H160 = rlp.val_at(9).ok()?;
	let scheme = PqScheme::decode(&mut &[rlp.val_at::<u8>(10).ok()?][..]).ok()?;
	let signature: Vec<u8> = rlp.val_at(11).ok()?;
	let transaction = EIP1559Transaction {
		chain_id: rlp.val_at(0).ok()?,
		nonce: rlp.val_at(1).ok()?,
		max_priority_fee_per_gas: rlp.val_at(2).ok()?,
		max_fee_per_gas: rlp.val_at(3).ok()?,
		gas_limit: rlp.val_at(4).ok()?,
		action: rlp.val_at(5).ok()?,
		value: rlp.val_at(6).ok()?,
		input: rlp.val_at(7).ok()?,
		access_list: rlp.list_at(8).ok()?,
		signature: record_signature(scheme, from),
	};
	Some((transaction, signature.try_into().ok()?, public))
}

/// The block record's signature: `v = 0`, `r = PQ_RECORD_TAG ‖ scheme ‖ from`, `s = 1`.
pub fn record_signature(scheme: PqScheme, from: H160) -> TransactionSignature {
	let mut r = [0u8; 32];
	r[..11].copy_from_slice(&PQ_RECORD_TAG);
	r[11] = scheme.using_encoded(|id| id[0]);
	r[12..].copy_from_slice(from.as_bytes());
	// `r` starts with the tag's 'b' (0x62), so 1 <= r, s < the secp256k1 order.
	TransactionSignature::new(false, H256(r), H256::from_low_u64_be(1))
		.expect("r and s are in range; qed")
}

/// The sender and scheme a block record names, or `None` if it is not a PQ transaction's record.
/// Unverified: the PQ signature is checked against them when the extrinsic is validated.
pub fn record_sender(transaction: &EIP1559Transaction) -> Option<(H160, PqScheme)> {
	let signature = &transaction.signature;
	let r = signature.r().as_bytes();
	if signature.odd_y_parity() ||
		*signature.s() != H256::from_low_u64_be(1) ||
		r[..11] != PQ_RECORD_TAG
	{
		return None;
	}
	let scheme = PqScheme::decode(&mut &r[11..12]).ok()?;
	Some((H160::from_slice(&r[12..]), scheme))
}

/// [`record_sender`] of any Ethereum transaction.
pub fn pq_sender(transaction: &TransactionV3) -> Option<(H160, PqScheme)> {
	match transaction {
		TransactionV3::EIP1559(transaction) => record_sender(transaction),
		_ => None,
	}
}

/// The message the Routine key of `scheme` signs for an envelope:
/// `ETH_TX_DOMAIN ‖ keccak256(PQ_TX_TYPE ‖ RLP(envelope items without pqSignature))`, the
/// attached public key, if any, being the last item.
pub fn signing_message(
	transaction: &EIP1559Transaction,
	from: H160,
	scheme: PqScheme,
	public: Option<&[u8]>,
) -> Vec<u8> {
	let mut s = RlpStream::new_list(11 + usize::from(public.is_some()));
	s.append(&transaction.chain_id);
	s.append(&transaction.nonce);
	s.append(&transaction.max_priority_fee_per_gas);
	s.append(&transaction.max_fee_per_gas);
	s.append(&transaction.gas_limit);
	s.append(&transaction.action);
	s.append(&transaction.value);
	s.append(&transaction.input);
	s.append_list(&transaction.access_list);
	s.append(&from);
	s.append(&scheme.using_encoded(|id| id[0]));
	if let Some(public) = public {
		s.append(&public);
	}
	let mut payload = alloc::vec![PQ_TX_TYPE];
	payload.extend_from_slice(&s.out());
	let mut msg = ETH_TX_DOMAIN.to_vec();
	msg.extend_from_slice(&sp_io::hashing::keccak_256(&payload));
	msg
}

/// Encodes an envelope. For tests and benchmarks; wallets build it themselves.
#[cfg(any(test, feature = "runtime-benchmarks"))]
pub fn encode_envelope(
	transaction: &EIP1559Transaction,
	from: H160,
	scheme: PqScheme,
	signature: &[u8],
	public: Option<&[u8]>,
) -> Vec<u8> {
	let mut s = RlpStream::new_list(12 + usize::from(public.is_some()));
	s.append(&transaction.chain_id);
	s.append(&transaction.nonce);
	s.append(&transaction.max_priority_fee_per_gas);
	s.append(&transaction.max_fee_per_gas);
	s.append(&transaction.gas_limit);
	s.append(&transaction.action);
	s.append(&transaction.value);
	s.append(&transaction.input);
	s.append_list(&transaction.access_list);
	s.append(&from);
	s.append(&scheme.using_encoded(|id| id[0]));
	s.append(&signature);
	if let Some(public) = public {
		s.append(&public);
	}
	let mut out = alloc::vec![PQ_TX_TYPE];
	out.extend_from_slice(&s.out());
	out
}
