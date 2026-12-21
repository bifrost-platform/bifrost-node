use crate::{
	mock::*, AuthAction, DisabledSchemes, Error, Event, KeyRole, NewPqKey, PqAccountOf,
	PqPublicKeyOf, PqScheme, WeightInfo, AUTH_DOMAIN, POP_DOMAIN,
};
use frame_support::{
	assert_noop, assert_ok,
	dispatch::{DispatchResult, DispatchResultWithPostInfo},
};
use sp_core::H256;
use sp_runtime::{DispatchError, TokenError};

use KeyRole::{Recovery, Routine};
use PqScheme::{MlDsa65, SlhDsaSha2_192s};

fn new_key(who: AccountId, key: &TestKey, role: KeyRole) -> NewPqKey {
	NewPqKey {
		scheme: key.scheme(),
		role,
		public: key.public().try_into().unwrap(),
		pop_sig: key.sign(&PqAccount::pop_message(&who)).try_into().unwrap(),
	}
}

/// A key whose PoP is never checked because an earlier rule rejects the call first.
fn unsigned_key(key: &TestKey, role: KeyRole) -> NewPqKey {
	NewPqKey {
		scheme: key.scheme(),
		role,
		public: key.public().try_into().unwrap(),
		pop_sig: vec![0u8; key.scheme().signature_len()].try_into().unwrap(),
	}
}

fn register(who: AccountId, keys: Vec<NewPqKey>) -> DispatchResult {
	PqAccount::register_pq_keys(RuntimeOrigin::signed(who), keys.try_into().unwrap())
}

fn nonce(who: AccountId) -> u32 {
	PqAccountOf::<Test>::get(who).map_or(0, |a| a.nonce)
}

fn set_key_auth_sig(who: AccountId, new: &NewPqKey, auth: &TestKey) -> Vec<u8> {
	let action = AuthAction::Set {
		scheme: new.scheme,
		role: new.role,
		public_hash: H256(sp_io::hashing::keccak_256(&new.public)),
	};
	auth.sign(&PqAccount::auth_message(&who, nonce(who), &action))
}

fn set_key_with(
	who: AccountId,
	new: NewPqKey,
	auth_scheme: PqScheme,
	auth_sig: Vec<u8>,
) -> DispatchResultWithPostInfo {
	PqAccount::set_pq_key(
		RuntimeOrigin::signed(who),
		new.scheme,
		new.role,
		new.public,
		new.pop_sig,
		auth_scheme,
		auth_sig.try_into().unwrap(),
	)
}

fn set_key(who: AccountId, new: NewPqKey, auth: &TestKey) -> DispatchResultWithPostInfo {
	let sig = set_key_auth_sig(who, &new, auth);
	set_key_with(who, new, auth.scheme(), sig)
}

/// `set_pq_key` with a correctly sized but unsigned `auth_sig`, for rules checked before it.
fn set_key_unsigned(
	who: AccountId,
	new: NewPqKey,
	auth_scheme: PqScheme,
) -> DispatchResultWithPostInfo {
	set_key_with(who, new, auth_scheme, vec![0u8; auth_scheme.signature_len()])
}

fn remove_key(who: AccountId, scheme: PqScheme, auth: &TestKey) -> DispatchResult {
	let msg = PqAccount::auth_message(&who, nonce(who), &AuthAction::Remove { scheme });
	PqAccount::remove_pq_key(
		RuntimeOrigin::signed(who),
		scheme,
		auth.scheme(),
		auth.sign(&msg).try_into().unwrap(),
	)
}

fn remove_key_unsigned(who: AccountId, scheme: PqScheme, auth_scheme: PqScheme) -> DispatchResult {
	PqAccount::remove_pq_key(
		RuntimeOrigin::signed(who),
		scheme,
		auth_scheme,
		vec![0u8; auth_scheme.signature_len()].try_into().unwrap(),
	)
}

#[test]
fn registers_one_routine_key_and_charges_storage() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));

		let account = PqAccountOf::<Test>::get(ALICE).unwrap();
		assert_eq!(account.keys.to_vec(), vec![(MlDsa65, Routine)]);
		assert_eq!(account.nonce, 0);
		assert!(!account.ecdsa_disabled);
		assert_eq!(PqPublicKeyOf::<Test>::get(ALICE, MlDsa65).unwrap().to_vec(), k.public());
		System::assert_has_event(
			Event::PqKeySet { account: ALICE, scheme: MlDsa65, role: Routine }.into(),
		);

		// 9-byte header + 2-byte length prefix + 1,952-byte key.
		let charge = 1_963 * FEE_PER_BYTE;
		assert_eq!(Balances::free_balance(ALICE), 1_000_000 - charge);
		assert_eq!(Balances::free_balance(TREASURY), 1 + charge);
	});
}

#[test]
fn registers_routine_and_recovery_keys_together() {
	new_test_ext().execute_with(|| {
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
		assert_ok!(register(
			ALICE,
			vec![new_key(ALICE, &ml, Routine), new_key(ALICE, &slh, Recovery)]
		));

		let account = PqAccountOf::<Test>::get(ALICE).unwrap();
		assert_eq!(account.keys.to_vec(), vec![(MlDsa65, Routine), (SlhDsaSha2_192s, Recovery)]);
		assert_eq!(
			PqPublicKeyOf::<Test>::get(ALICE, SlhDsaSha2_192s).unwrap().to_vec(),
			slh.public()
		);
		// 11-byte header + (2 + 1,952) + (1 + 48).
		assert_eq!(Balances::free_balance(ALICE), 1_000_000 - 2_014 * FEE_PER_BYTE);
	});
}

#[test]
fn register_rejects_bad_input() {
	new_test_ext().execute_with(|| {
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));

		assert_noop!(register(ALICE, vec![]), Error::<Test>::NoKeys);
		assert_noop!(
			register(ALICE, vec![unsigned_key(&slh, Recovery)]),
			Error::<Test>::NoRoutineKey
		);
		assert_noop!(
			register(
				ALICE,
				vec![unsigned_key(&ml, Routine), unsigned_key(&TestKey::ml(2), Recovery)]
			),
			Error::<Test>::DuplicateScheme
		);

		let mut short_key = unsigned_key(&ml, Routine);
		short_key.public.pop();
		assert_noop!(register(ALICE, vec![short_key]), Error::<Test>::BadPublicKeyLength);

		let mut short_sig = unsigned_key(&ml, Routine);
		short_sig.pop_sig.pop();
		assert_noop!(register(ALICE, vec![short_sig]), Error::<Test>::BadSignatureLength);

		// A PoP made for another account does not carry over.
		assert_noop!(
			register(ALICE, vec![new_key(BOB, &ml, Routine)]),
			Error::<Test>::InvalidProofOfPossession
		);

		assert_ok!(register(ALICE, vec![new_key(ALICE, &ml, Routine)]));
		assert_noop!(
			register(ALICE, vec![new_key(ALICE, &ml, Routine)]),
			Error::<Test>::AlreadyRegistered
		);
	});
}

#[test]
fn register_needs_balance_for_the_storage_charge() {
	new_test_ext().execute_with(|| {
		let poor = AccountId20([3; 20]);
		let _ = Balances::force_set_balance(RuntimeOrigin::root(), poor, 100);
		let k = TestKey::ml(1);
		assert_noop!(
			register(poor, vec![new_key(poor, &k, Routine)]),
			DispatchError::Token(TokenError::FundsUnavailable)
		);
	});
}

#[test]
fn routine_key_replaces_itself_and_auth_sig_cannot_be_replayed() {
	new_test_ext().execute_with(|| {
		let (old, new) = (TestKey::ml(1), TestKey::ml(2));
		assert_ok!(register(ALICE, vec![new_key(ALICE, &old, Routine)]));
		let balance = Balances::free_balance(ALICE);

		let replacement = new_key(ALICE, &new, Routine);
		let sig = set_key_auth_sig(ALICE, &replacement, &old);
		let info = set_key_with(ALICE, replacement.clone(), MlDsa65, sig.clone()).unwrap();
		// Nothing charged, so the charge's weight is refunded.
		assert_eq!(info.actual_weight, Some(<() as WeightInfo>::set_pq_key(0)));

		assert_eq!(PqPublicKeyOf::<Test>::get(ALICE, MlDsa65).unwrap().to_vec(), new.public());
		assert_eq!(nonce(ALICE), 1);
		// Same size: no storage charge.
		assert_eq!(Balances::free_balance(ALICE), balance);

		// The nonce moved on and the old key is gone: the same approval no longer verifies.
		assert_noop!(
			set_key_with(ALICE, replacement, MlDsa65, sig),
			Error::<Test>::InvalidAuthSignature
		);
	});
}

#[test]
fn auth_sig_is_bound_to_the_action() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));

		// Approval for one new key, submitted with another.
		let approved = new_key(ALICE, &TestKey::ml(2), Routine);
		let sig = set_key_auth_sig(ALICE, &approved, &k);
		assert_noop!(
			set_key_with(ALICE, new_key(ALICE, &TestKey::ml(3), Routine), MlDsa65, sig),
			Error::<Test>::InvalidAuthSignature
		);
		assert_noop!(
			set_key_unsigned(ALICE, new_key(ALICE, &TestKey::ml(2), Routine), SlhDsaSha2_192s),
			Error::<Test>::AuthKeyNotRegistered
		);
	});
}

#[test]
fn recovery_key_rules() {
	new_test_ext().execute_with(|| {
		let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
		assert_ok!(register(ALICE, vec![new_key(ALICE, &ml, Routine)]));

		// With no Recovery key yet, a Routine key may add one.
		assert_ok!(set_key(ALICE, new_key(ALICE, &slh, Recovery), &ml));
		assert_eq!(
			PqAccountOf::<Test>::get(ALICE).unwrap().role_of(SlhDsaSha2_192s),
			Some(Recovery)
		);

		// Once it exists, only a Recovery key may replace, remove or add Recovery keys.
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&TestKey::slh(2), Recovery), MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&TestKey::slh(2), Routine), MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&ml, Recovery), MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);
		assert_noop!(
			remove_key_unsigned(ALICE, SlhDsaSha2_192s, MlDsa65),
			Error::<Test>::RecoveryKeyRequired
		);

		// The Recovery key replaces a lost Routine key...
		let ml2 = TestKey::ml(2);
		assert_ok!(set_key(ALICE, new_key(ALICE, &ml2, Routine), &slh));
		assert_eq!(PqPublicKeyOf::<Test>::get(ALICE, MlDsa65).unwrap().to_vec(), ml2.public());

		// ...and can remove itself.
		assert_ok!(remove_key(ALICE, SlhDsaSha2_192s, &slh));
		let account = PqAccountOf::<Test>::get(ALICE).unwrap();
		assert_eq!(account.keys.to_vec(), vec![(MlDsa65, Routine)]);
		assert_eq!(account.nonce, 3);
		assert!(PqPublicKeyOf::<Test>::get(ALICE, SlhDsaSha2_192s).is_none());
		System::assert_last_event(
			Event::PqKeyRemoved { account: ALICE, scheme: SlhDsaSha2_192s }.into(),
		);
	});
}

#[test]
fn last_routine_key_stays() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
		assert_noop!(remove_key_unsigned(ALICE, MlDsa65, MlDsa65), Error::<Test>::NoRoutineKey);
		assert_noop!(
			set_key_unsigned(ALICE, unsigned_key(&k, Recovery), MlDsa65),
			Error::<Test>::NoRoutineKey
		);
		assert_noop!(
			remove_key_unsigned(ALICE, SlhDsaSha2_192s, MlDsa65),
			Error::<Test>::KeyNotFound
		);
		assert_noop!(remove_key_unsigned(BOB, MlDsa65, MlDsa65), Error::<Test>::NotRegistered);
	});
}

#[test]
fn disabled_scheme_authorizes_nothing() {
	new_test_ext().execute_with(|| {
		let k = TestKey::ml(1);
		assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));

		assert_noop!(
			PqAccount::set_scheme_status(RuntimeOrigin::signed(ALICE), MlDsa65, false),
			DispatchError::BadOrigin
		);
		assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
		System::assert_last_event(
			Event::SchemeStatusChanged { scheme: MlDsa65, enabled: false }.into(),
		);
		assert_eq!(DisabledSchemes::<Test>::get().to_vec(), vec![MlDsa65]);

		assert_noop!(
			set_key(ALICE, new_key(ALICE, &TestKey::ml(2), Routine), &k),
			Error::<Test>::SchemeDisabled
		);
		assert_noop!(register(BOB, vec![new_key(BOB, &k, Routine)]), Error::<Test>::SchemeDisabled);

		// Turning it off twice is a no-op.
		let events = System::events().len();
		assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
		assert_eq!(System::events().len(), events);

		assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, true));
		assert!(DisabledSchemes::<Test>::get().is_empty());
		assert_ok!(set_key(ALICE, new_key(ALICE, &TestKey::ml(2), Routine), &k));
	});
}

#[test]
fn message_layout() {
	new_test_ext().execute_with(|| {
		let genesis = System::block_hash(0);
		let pop = PqAccount::pop_message(&ALICE);
		assert_eq!(pop, [POP_DOMAIN, genesis.as_bytes(), &ALICE.0].concat());

		let auth =
			PqAccount::auth_message(&ALICE, 7, &AuthAction::Remove { scheme: SlhDsaSha2_192s });
		let expected =
			[AUTH_DOMAIN, genesis.as_bytes(), &ALICE.0, &7u32.to_le_bytes(), &[1, 2]].concat();
		assert_eq!(auth, expected);
	});
}

mod pq_transactions {
	use super::*;
	use crate::{VerifyPqSignature, TX_DOMAIN};
	use frame_support::{dispatch::GetDispatchInfo, pallet_prelude::TransactionSource};
	use parity_scale_codec::Encode;
	use sp_core::H160;
	use sp_runtime::{
		traits::{AsSystemOriginSigner, DispatchTransaction, TransactionExtension},
		transaction_validity::{InvalidTransaction, TransactionValidityError},
	};

	/// A PQ pipeline cut down to the signature and the nonce, enough to show what is signed.
	type Pipeline = (VerifyPqSignature<Test>, frame_system::CheckNonce<Test>);
	const VERSION: u8 = 1;

	fn remark() -> RuntimeCall {
		RuntimeCall::System(frame_system::Call::remark { remark: vec![1, 2, 3] })
	}

	/// Signs `call` with `nonce` the way a wallet does: over the extension version, the call and
	/// the data of the extensions after `VerifyPqSignature`.
	fn signed(who: AccountId, key: &TestKey, call: &RuntimeCall, nonce: u32) -> Pipeline {
		signed_with_key(who, key, call, nonce, None)
	}

	/// [`signed`], carrying `public` as a new PQ account's transactions do.
	fn signed_with_key(
		who: AccountId,
		key: &TestKey,
		call: &RuntimeCall,
		nonce: u32,
		public: Option<Vec<u8>>,
	) -> Pipeline {
		let nonce_ext = frame_system::CheckNonce::<Test>::from(nonce);
		let hash = sp_io::hashing::blake2_256(&(VERSION, call, &nonce_ext).encode());
		let sig = key.sign(&PqAccount::tx_message(&who, &hash, public.as_deref()));
		let public = public.map(|p| p.try_into().unwrap());
		(VerifyPqSignature::new(who, key.scheme(), sig.try_into().unwrap(), public), nonce_ext)
	}

	/// Validates, prepares and dispatches `call` as a block does; the call's own result inside.
	fn dispatch(
		ext: Pipeline,
		call: RuntimeCall,
	) -> Result<DispatchResult, TransactionValidityError> {
		let info = call.get_dispatch_info();
		ext.dispatch_transaction(RuntimeOrigin::none(), call, &info, 0, VERSION)
			.map(|result| result.map(|_| ()).map_err(|e| e.error))
	}

	fn validate(
		ext: &Pipeline,
		call: &RuntimeCall,
	) -> Result<Option<AccountId>, TransactionValidityError> {
		let (_, _, origin) = ext.validate_only(
			RuntimeOrigin::none(),
			call,
			&call.get_dispatch_info(),
			0,
			TransactionSource::External,
			VERSION,
		)?;
		Ok(origin.as_system_origin_signer().copied())
	}

	#[test]
	fn a_routine_key_signs_a_transaction() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			let call = remark();

			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &call), Ok(Some(ALICE)));
			assert_eq!(
				PqAccount::tx_message(&ALICE, &[7; 32], None),
				[TX_DOMAIN, &ALICE.0, &[7; 32]].concat()
			);
			assert_eq!(
				PqAccount::tx_message(&ALICE, &[7; 32], Some(&[9; 3])),
				[TX_DOMAIN, &ALICE.0, &[7; 32], &[9; 3]].concat()
			);
		});
	}

	#[test]
	fn the_signature_covers_the_call_and_later_extensions() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			let call = remark();
			let bad_proof = Err(InvalidTransaction::BadProof.into());

			// The nonce is another extension's data.
			let (sig, _) = signed(ALICE, &k, &call, 0);
			assert_eq!(validate(&(sig, frame_system::CheckNonce::from(1)), &call), bad_proof);
			// Another call.
			let other = RuntimeCall::System(frame_system::Call::remark { remark: vec![] });
			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &other), bad_proof);
			// Another account with the same key cannot reuse it.
			assert_ok!(register(BOB, vec![new_key(BOB, &k, Routine)]));
			let (mut sig, nonce) = signed(ALICE, &k, &call, 0);
			sig.account = BOB;
			assert_eq!(validate(&(sig, nonce), &call), bad_proof);
		});
	}

	#[test]
	fn a_recovery_key_signs_only_key_management() {
		new_test_ext().execute_with(|| {
			let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
			assert_ok!(register(
				ALICE,
				vec![new_key(ALICE, &ml, Routine), new_key(ALICE, &slh, Recovery)]
			));
			let call = remark();
			assert_eq!(
				validate(&signed(ALICE, &slh, &call, 0), &call),
				Err(InvalidTransaction::BadSigner.into())
			);

			let manage = RuntimeCall::PqAccount(crate::Call::remove_pq_key {
				scheme: MlDsa65,
				auth_scheme: SlhDsaSha2_192s,
				auth_sig: Default::default(),
			});
			assert_eq!(validate(&signed(ALICE, &slh, &manage, 0), &manage), Ok(Some(ALICE)));
		});
	}

	#[test]
	fn cheap_checks_come_before_the_verify() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			let call = remark();
			let bad_signer = Err(InvalidTransaction::BadSigner.into());

			// No keys.
			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &call), bad_signer);

			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			// No key of the scheme.
			let (mut ext, nonce) = signed(ALICE, &k, &call, 0);
			ext.scheme = SlhDsaSha2_192s;
			assert_eq!(validate(&(ext, nonce), &call), bad_signer);
			// Wrong signature length.
			let (mut ext, nonce) = signed(ALICE, &k, &call, 0);
			ext.signature = vec![0; 10].try_into().unwrap();
			assert_eq!(validate(&(ext, nonce), &call), Err(InvalidTransaction::BadProof.into()));
			// Disabled scheme.
			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
			assert_eq!(validate(&signed(ALICE, &k, &call, 0), &call), bad_signer);
			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, true));
			// No balance to pay a fee.
			assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), ALICE, 0));
			assert_eq!(
				validate(&signed(ALICE, &k, &call, 0), &call),
				Err(InvalidTransaction::Payment.into())
			);
		});
	}

	/// The new account whose address `key` derives, funded with `balance`.
	fn new_pq_account(key: &TestKey, balance: u64) -> AccountId {
		let who = AccountId::from(crate::pq_address(key.scheme(), &key.public()));
		assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), who, balance));
		who
	}

	const INIT_CHARGE: u64 = 1_963 * FEE_PER_BYTE;

	#[test]
	fn a_new_pq_account_initializes_with_its_first_transaction() {
		new_test_ext().execute_with(|| {
			let key = TestKey::ml(3);
			let who = new_pq_account(&key, 100_000);
			assert_eq!(
				who,
				AccountId::from(H160::from_slice(
					&sp_io::hashing::keccak_256(
						&[crate::ADDRESS_DOMAIN, &[1], &key.public()].concat()
					)[12..]
				))
			);
			let call = remark();
			let first = signed_with_key(who, &key, &call, 0, Some(key.public()));
			// Weighs the init too.
			let verify = <() as WeightInfo>::verify_pq_signature(0);
			assert!(first.0.weight(&call).all_gt(verify));

			assert_eq!(dispatch(first, call.clone()), Ok(Ok(())));
			let header = PqAccountOf::<Test>::get(who).unwrap();
			assert_eq!(header.keys.to_vec(), vec![(MlDsa65, Routine)]);
			assert!(header.ecdsa_disabled);
			assert_eq!(PqPublicKeyOf::<Test>::get(who, MlDsa65).unwrap().to_vec(), key.public());
			assert_eq!(Balances::free_balance(who), 100_000 - INIT_CHARGE);
			assert_eq!(Balances::free_balance(TREASURY), 1 + INIT_CHARGE);
			System::assert_has_event(
				Event::PqKeySet { account: who, scheme: MlDsa65, role: Routine }.into(),
			);

			// The key may still ride along, which charges nothing more; or be left out.
			let again = signed_with_key(who, &key, &call, 1, Some(key.public()));
			assert_eq!(dispatch(again, call.clone()), Ok(Ok(())));
			assert_eq!(dispatch(signed(who, &key, &call, 2), call.clone()), Ok(Ok(())));
			assert_eq!(Balances::free_balance(who), 100_000 - INIT_CHARGE);
			assert_eq!(System::account_nonce(who), 3);

			// Another key is refused, even one whose address it is not.
			let other = TestKey::ml(4);
			let ext = signed_with_key(who, &other, &call, 3, Some(other.public()));
			assert_eq!(validate(&ext, &call), Err(InvalidTransaction::BadSigner.into()));
		});
	}

	#[test]
	fn the_init_stays_when_the_call_fails() {
		new_test_ext().execute_with(|| {
			let key = TestKey::ml(3);
			let who = new_pq_account(&key, 100_000);
			let call = RuntimeCall::PqAccount(crate::Call::set_scheme_status {
				scheme: MlDsa65,
				enabled: false,
			});
			let ext = signed_with_key(who, &key, &call, 0, Some(key.public()));
			assert_eq!(dispatch(ext, call), Ok(Err(DispatchError::BadOrigin)));
			assert!(PqAccountOf::<Test>::contains_key(who));
			assert_eq!(Balances::free_balance(who), 100_000 - INIT_CHARGE);
		});
	}

	#[test]
	fn an_init_the_account_cannot_pay_after_its_call_is_skipped() {
		new_test_ext().execute_with(|| {
			let key = TestKey::ml(3);
			let who = new_pq_account(&key, 100_000);
			// The pool lets it in, but the call leaves too little for the storage charge, as a
			// fee and tip could.
			let call = RuntimeCall::Balances(pallet_balances::Call::transfer_keep_alive {
				dest: BOB,
				value: 100_000 - INIT_CHARGE,
			});
			let ext = signed_with_key(who, &key, &call, 0, Some(key.public()));
			assert_eq!(validate(&ext, &call), Ok(Some(who)));
			// The transaction stays valid, so it pays its fee; only the init is skipped.
			assert_eq!(dispatch(ext, call), Ok(Ok(())));
			assert!(!PqAccountOf::<Test>::contains_key(who));
			assert_eq!(Balances::free_balance(who), INIT_CHARGE);
			assert_eq!(System::account_nonce(who), 1);
		});
	}

	#[test]
	fn a_new_pq_account_needs_its_own_key_and_the_storage_charge() {
		new_test_ext().execute_with(|| {
			let key = TestKey::ml(3);
			let who = new_pq_account(&key, 100_000);
			let call = remark();
			let bad_signer = Err(InvalidTransaction::BadSigner.into());

			// Without the key, or with one whose address is another.
			assert_eq!(validate(&signed(who, &key, &call, 0), &call), bad_signer);
			let other = TestKey::ml(4);
			let ext = signed_with_key(who, &other, &call, 0, Some(other.public()));
			assert_eq!(validate(&ext, &call), bad_signer);
			// The key under another scheme id.
			let (mut ext, nonce) = signed_with_key(who, &key, &call, 0, Some(key.public()));
			ext.scheme = SlhDsaSha2_192s;
			assert_eq!(validate(&(ext, nonce), &call), bad_signer);
			// A disabled scheme.
			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
			let first = || signed_with_key(who, &key, &call, 0, Some(key.public()));
			assert_eq!(validate(&first(), &call), bad_signer);
			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, true));
			// Code at the address (EIP-3607).
			let address = H160::from(who);
			pallet_evm::AccountCodes::<Test>::insert(address, vec![0x60]);
			assert_eq!(validate(&first(), &call), bad_signer);
			pallet_evm::AccountCodes::<Test>::remove(address);
			// Too little balance for the storage charge.
			assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), who, INIT_CHARGE));
			assert_eq!(validate(&first(), &call), Err(InvalidTransaction::Payment.into()));

			assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), who, INIT_CHARGE + 1));
			assert_eq!(validate(&first(), &call), Ok(Some(who)));
		});
	}

	#[test]
	fn an_existing_account_accepts_only_its_routine_key_attached() {
		new_test_ext().execute_with(|| {
			let (ml, slh) = (TestKey::ml(1), TestKey::slh(1));
			assert_ok!(register(
				ALICE,
				vec![new_key(ALICE, &ml, Routine), new_key(ALICE, &slh, Recovery)]
			));
			let manage = RuntimeCall::PqAccount(crate::Call::remove_pq_key {
				scheme: MlDsa65,
				auth_scheme: SlhDsaSha2_192s,
				auth_sig: Default::default(),
			});
			let ext = signed_with_key(ALICE, &ml, &manage, 0, Some(ml.public()));
			assert_eq!(validate(&ext, &manage), Ok(Some(ALICE)));
			let ext = signed_with_key(ALICE, &slh, &manage, 0, Some(slh.public()));
			assert_eq!(validate(&ext, &manage), Err(InvalidTransaction::BadSigner.into()));

			// The signature covers the attached key: no one else can add it, or strip it.
			let (mut ext, nonce) = signed(ALICE, &ml, &manage, 0);
			ext.public = Some(ml.public().try_into().unwrap());
			assert_eq!(validate(&(ext, nonce), &manage), Err(InvalidTransaction::BadProof.into()));
			let (mut ext, nonce) = signed_with_key(ALICE, &ml, &manage, 0, Some(ml.public()));
			ext.public = None;
			assert_eq!(validate(&(ext, nonce), &manage), Err(InvalidTransaction::BadProof.into()));
		});
	}

	#[test]
	fn an_already_authorized_origin_is_rejected() {
		new_test_ext().execute_with(|| {
			let k = TestKey::ml(1);
			assert_ok!(register(ALICE, vec![new_key(ALICE, &k, Routine)]));
			let call = remark();
			let (ext, _) = signed(ALICE, &k, &call, 0);
			let result = ext.validate_only(
				RuntimeOrigin::signed(BOB),
				&call,
				&call.get_dispatch_info(),
				0,
				TransactionSource::External,
				VERSION,
			);
			assert_eq!(result.err(), Some(InvalidTransaction::BadSigner.into()));
		});
	}
}

mod eth_transactions {
	use super::*;
	use crate::{eth, Call};
	use ethereum::{
		eip1559::TransactionSignature, EIP1559Transaction, TransactionAction, TransactionV3,
	};
	use frame_support::dispatch::GetDispatchInfo;
	use pallet_evm::{GasWeightMapping, TransactionValidationError};
	use parity_scale_codec::Encode;
	use sp_core::{H160, U256};
	use sp_runtime::{
		traits::Dispatchable,
		transaction_validity::{InvalidTransaction, TransactionValidityError},
	};

	/// The design's `txExtraGas`: verify weight / 6,250 ps per gas + 16 gas per signature byte.
	const ML_EXTRA_GAS: u64 = 64_640 + 52_944;
	const SLH_EXTRA_GAS: u64 = 174_880 + 259_584;
	const GAS_LIMIT: u64 = 200_000;
	const VALUE: u64 = 1_000;

	fn h160(who: AccountId) -> H160 {
		who.into()
	}

	fn transfer(from: AccountId, scheme: PqScheme) -> EIP1559Transaction {
		EIP1559Transaction {
			chain_id: CHAIN_ID,
			nonce: U256::zero(),
			max_priority_fee_per_gas: U256::zero(),
			max_fee_per_gas: GAS_PRICE.into(),
			gas_limit: GAS_LIMIT.into(),
			action: TransactionAction::Call(h160(BOB)),
			value: VALUE.into(),
			input: vec![],
			access_list: vec![],
			signature: eth::record_signature(scheme, h160(from)),
		}
	}

	/// Signs `tx` with `key` as a wallet does, and turns the envelope into the call the node
	/// submits.
	fn signed(tx: EIP1559Transaction, from: AccountId, key: &TestKey) -> Call<Test> {
		signed_with_key(tx, from, key, None)
	}

	/// [`signed`], with `public` appended as a new PQ account's transactions do.
	fn signed_with_key(
		tx: EIP1559Transaction,
		from: AccountId,
		key: &TestKey,
		public: Option<&[u8]>,
	) -> Call<Test> {
		let (from, scheme) = (h160(from), key.scheme());
		let sig = key.sign(&eth::signing_message(&tx, from, scheme, public));
		let (transaction, signature, public) =
			eth::decode_envelope(&eth::encode_envelope(&tx, from, scheme, &sig, public)).unwrap();
		Call::transact { transaction, signature, public }
	}

	/// A correctly sized signature that does not verify, for checks that come before the verify.
	fn unsigned(tx: EIP1559Transaction, scheme: PqScheme) -> Call<Test> {
		let signature = vec![0u8; scheme.signature_len()].try_into().unwrap();
		Call::transact { transaction: tx, signature, public: None }
	}

	fn check(call: &Call<Test>) -> Result<H160, TransactionValidityError> {
		call.check_self_contained().unwrap()
	}

	fn custom(error: TransactionValidationError) -> TransactionValidityError {
		InvalidTransaction::Custom(error as u8).into()
	}

	/// Checks, pre-dispatches and dispatches `call` as a block does a self-contained extrinsic.
	fn apply(call: Call<Test>) -> DispatchResultWithPostInfo {
		let from = check(&call).unwrap();
		let call = RuntimeCall::from(call);
		let RuntimeCall::PqAccount(inner) = &call else { unreachable!() };
		inner
			.pre_dispatch_self_contained(&from, &call.get_dispatch_info(), 0)
			.unwrap()
			.unwrap();
		call.dispatch(pallet_ethereum::RawOrigin::EthereumTransaction(from).into())
	}

	fn register_ml(who: AccountId) -> TestKey {
		let key = TestKey::ml(1);
		assert_ok!(register(who, vec![new_key(who, &key, Routine)]));
		key
	}

	#[test]
	fn extra_gas_pays_for_the_verify_and_the_signature_bytes() {
		new_test_ext().execute_with(|| {
			assert_eq!(PqAccount::tx_extra_gas(MlDsa65), ML_EXTRA_GAS);
			assert_eq!(PqAccount::tx_extra_gas(SlhDsaSha2_192s), SLH_EXTRA_GAS);
			let config = PqAccount::evm_config(PqAccount::tx_extra_gas(MlDsa65));
			assert_eq!(config.gas_transaction_call, 21_000 + ML_EXTRA_GAS);
			assert_eq!(config.gas_transaction_create, 53_000 + ML_EXTRA_GAS);
		});
	}

	#[test]
	fn envelope_and_record_layout() {
		let key = TestKey::ml(1);
		let tx = transfer(ALICE, MlDsa65);
		let sig = key.sign(&eth::signing_message(&tx, h160(ALICE), MlDsa65, None));
		let envelope = eth::encode_envelope(&tx, h160(ALICE), MlDsa65, &sig, None);
		assert_eq!(envelope[0], 0x50);

		let (record, signature, public) = eth::decode_envelope(&envelope).unwrap();
		assert_eq!(record, tx);
		assert_eq!(signature.to_vec(), sig);
		assert_eq!(public, None);

		// A 13th item is the attached public key; the record, so the hash, is the same.
		let with_key = eth::encode_envelope(&tx, h160(ALICE), MlDsa65, &sig, Some(&key.public()));
		let (keyed_record, _, public) = eth::decode_envelope(&with_key).unwrap();
		assert_eq!(keyed_record, record);
		assert_eq!(public.unwrap().to_vec(), key.public());
		// A 14th item, or a key longer than any scheme's, is malformed.
		let mut s = rlp::RlpStream::new_list(14);
		for item in rlp::Rlp::new(&with_key[1..]).iter() {
			s.append_raw(item.as_raw(), 1);
		}
		s.append(&0u8);
		assert!(eth::decode_envelope(&[&[0x50][..], &s.out()].concat()).is_none());
		let too_long = eth::encode_envelope(&tx, h160(ALICE), MlDsa65, &sig, Some(&[1; 1_953]));
		assert!(eth::decode_envelope(&too_long).is_none());

		// v = 0, r = "bifrost-pq1" ‖ scheme id ‖ from, s = 1.
		let r = record.signature.r().as_bytes();
		assert_eq!([&r[..11], &r[11..12], &r[12..]], [b"bifrost-pq1", &[1][..], &ALICE.0[..]]);
		assert_eq!(*record.signature.s(), H256::from_low_u64_be(1));
		assert!(!record.signature.odd_y_parity());
		assert_eq!(eth::record_sender(&record), Some((h160(ALICE), MlDsa65)));

		// The record is a standard EIP-1559 transaction, and its hash the transaction hash.
		let record = TransactionV3::EIP1559(record);
		let bytes = ethereum::EnvelopedEncodable::encode(&record);
		assert_eq!(bytes[0], 2);
		let decoded: TransactionV3 = ethereum::EnvelopedDecodable::decode(&bytes).unwrap();
		assert_eq!(decoded.hash(), record.hash());
		assert!(PqAccount::is_pq_record(&decoded));

		// Malformed envelopes.
		assert!(eth::decode_envelope(&[&[0x02], &envelope[1..]].concat()).is_none());
		assert!(eth::decode_envelope(&[&envelope[..], &[0]].concat()).is_none());
		assert!(eth::decode_envelope(&envelope[..envelope.len() - 1]).is_none());
		assert!(eth::decode_envelope(&[]).is_none());

		// Another scheme id, `s` or `v` is not a PQ record.
		let mut other_scheme = tx.signature.r().0;
		other_scheme[11] = 9;
		let one = H256::from_low_u64_be(1);
		for (odd_y_parity, r, s) in [
			(false, H256(other_scheme), one),
			(false, *tx.signature.r(), H256::from_low_u64_be(2)),
			(true, *tx.signature.r(), one),
		] {
			let signature = TransactionSignature::new(odd_y_parity, r, s).unwrap();
			let other = EIP1559Transaction { signature, ..tx.clone() };
			assert_eq!(eth::record_sender(&other), None);
		}
	}

	#[test]
	fn a_routine_key_sends_an_ethereum_transaction() {
		new_test_ext().execute_with(|| {
			let key = register_ml(ALICE);
			let (alice_before, bob_before) =
				(Balances::free_balance(ALICE), Balances::free_balance(BOB));
			let call = signed(transfer(ALICE, MlDsa65), ALICE, &key);
			let record = call.ethereum_transaction().unwrap();

			// Weighed by its gas limit, like an Ethereum transaction.
			let info = RuntimeCall::from(call.clone()).get_dispatch_info();
			assert_eq!(
				info.call_weight,
				<Test as pallet_evm::Config>::GasWeightMapping::gas_to_weight(GAS_LIMIT, true)
			);

			// The pool tags it by (sender, nonce), as an Ethereum transaction.
			assert_eq!(check(&call), Ok(h160(ALICE)));
			let valid = call.validate_self_contained(&h160(ALICE), &info, 0).unwrap().unwrap();
			assert_eq!(valid.provides, vec![(h160(ALICE), U256::zero()).encode()]);

			assert_ok!(apply(call));

			// In the EVM block: the record, its sender, and the extra gas in gasUsed.
			let (tx, status, receipt) = pallet_ethereum::Pending::<Test>::get(0).unwrap();
			assert_eq!(tx, record);
			assert_eq!((status.from, status.transaction_hash), (h160(ALICE), record.hash()));
			let ethereum::ReceiptV4::EIP1559(receipt) = receipt else { panic!("not EIP-1559") };
			let used = 21_000 + ML_EXTRA_GAS;
			assert_eq!((receipt.status_code, receipt.used_gas), (1, used.into()));
			assert_eq!(Balances::free_balance(ALICE), alice_before - used * GAS_PRICE - VALUE);
			assert_eq!(Balances::free_balance(BOB), bob_before + VALUE);
			assert_eq!(System::account_nonce(ALICE), 1);

			// The same transaction again is stale.
			let replay = signed(transfer(ALICE, MlDsa65), ALICE, &key);
			assert_eq!(check(&replay), Err(InvalidTransaction::Stale.into()));
		});
	}

	#[test]
	fn cheap_checks_come_before_the_verify() {
		new_test_ext().execute_with(|| {
			let tx = || transfer(ALICE, MlDsa65);
			// Not registered.
			assert_eq!(check(&unsigned(tx(), MlDsa65)), Err(InvalidTransaction::BadSigner.into()));

			let ml = TestKey::ml(1);
			let slh = TestKey::slh(2);
			assert_ok!(register(
				ALICE,
				vec![new_key(ALICE, &ml, Routine), new_key(ALICE, &slh, Recovery)]
			));
			// Every call below carries a signature that does not verify, so each error shows
			// that its check runs first.
			let cases = [
				(
					EIP1559Transaction { chain_id: 1, ..tx() },
					MlDsa65,
					custom(TransactionValidationError::InvalidChainId),
				),
				// A Recovery key does not sign transactions.
				(
					transfer(ALICE, SlhDsaSha2_192s),
					SlhDsaSha2_192s,
					InvalidTransaction::BadSigner.into(),
				),
				(
					EIP1559Transaction { value: U256::from(1_000_000), ..tx() },
					MlDsa65,
					InvalidTransaction::Payment.into(),
				),
				(
					EIP1559Transaction { gas_limit: (21_000 + ML_EXTRA_GAS - 1).into(), ..tx() },
					MlDsa65,
					custom(TransactionValidationError::GasLimitTooLow),
				),
				(tx(), MlDsa65, custom(TransactionValidationError::InvalidSignature)),
			];
			for (tx, scheme, error) in cases {
				assert_eq!(check(&unsigned(tx, scheme)), Err(error));
			}
			let short = Call::<Test>::transact {
				transaction: tx(),
				signature: vec![0; 10].try_into().unwrap(),
				public: None,
			};
			assert_eq!(check(&short), Err(custom(TransactionValidationError::InvalidSignature)));

			System::inc_account_nonce(ALICE);
			assert_eq!(check(&unsigned(tx(), MlDsa65)), Err(InvalidTransaction::Stale.into()));

			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
			let next = EIP1559Transaction { nonce: 1.into(), ..tx() };
			assert_eq!(check(&signed(next, ALICE, &ml)), Err(InvalidTransaction::BadSigner.into()));
		});
	}

	#[test]
	fn the_signature_covers_every_field() {
		new_test_ext().execute_with(|| {
			let key = register_ml(ALICE);
			let call = signed(transfer(ALICE, MlDsa65), ALICE, &key);
			assert_ok!(check(&call));
			let Call::transact { transaction, signature, .. } = call else { unreachable!() };
			let tampered = [
				EIP1559Transaction { value: (VALUE + 1).into(), ..transaction.clone() },
				EIP1559Transaction { action: TransactionAction::Create, ..transaction.clone() },
				EIP1559Transaction { input: vec![1], ..transaction.clone() },
			];
			for transaction in tampered {
				let call = Call::<Test>::transact {
					transaction,
					signature: signature.clone(),
					public: None,
				};
				assert_eq!(check(&call), Err(custom(TransactionValidationError::InvalidSignature)));
			}
			// A record that does not name a PQ sender.
			let ecdsa_signature =
				TransactionSignature::new(false, H256::repeat_byte(1), H256::repeat_byte(1))
					.unwrap();
			let ecdsa = EIP1559Transaction { signature: ecdsa_signature, ..transaction };
			let call = Call::<Test>::transact { transaction: ecdsa, signature, public: None };
			assert_eq!(check(&call), Err(custom(TransactionValidationError::InvalidSignature)));
		});
	}

	#[test]
	fn validation_checks_the_exact_intrinsic_gas_with_the_extra() {
		new_test_ext().execute_with(|| {
			let key = register_ml(ALICE);
			// 100 non-zero data bytes cost 1,600 gas, which the precheck's lower bound leaves out.
			let tx = EIP1559Transaction {
				input: vec![1; 100],
				gas_limit: (21_000 + ML_EXTRA_GAS + 100).into(),
				..transfer(ALICE, MlDsa65)
			};
			let call = signed(tx, ALICE, &key);
			assert_ok!(check(&call));
			let info = RuntimeCall::from(call.clone()).get_dispatch_info();
			let gas_too_low = Some(Err(custom(TransactionValidationError::GasLimitTooLow)));
			assert_eq!(call.validate_self_contained(&h160(ALICE), &info, 0), gas_too_low);
			assert_eq!(
				call.pre_dispatch_self_contained(&h160(ALICE), &info, 0),
				gas_too_low.map(|r| r.map(|_| ()))
			);
		});
	}

	#[test]
	fn transact_needs_its_senders_ethereum_origin() {
		new_test_ext().execute_with(|| {
			let key = register_ml(ALICE);
			let call = RuntimeCall::from(signed(transfer(ALICE, MlDsa65), ALICE, &key));
			for origin in [
				RuntimeOrigin::signed(ALICE),
				pallet_ethereum::RawOrigin::EthereumTransaction(h160(BOB)).into(),
			] {
				assert_eq!(
					call.clone().dispatch(origin).unwrap_err().error,
					DispatchError::BadOrigin
				);
			}
			assert!(pallet_ethereum::Pending::<Test>::get(0).is_none());
		});
	}

	/// `init_extra_gas(ML-DSA-65)`: 16 gas per key byte + 146 gas per stored byte.
	const ML_INIT_GAS: u64 = 16 * 1_952 + 146 * 1_963;
	const ML_KEY_GAS: u64 = 16 * 1_952;

	#[test]
	fn init_extra_gas_pays_for_the_key_bytes_and_its_storage() {
		new_test_ext().execute_with(|| {
			// What `register_pq_keys` stores for one ML-DSA-65 key, and charges natively.
			assert_eq!(crate::init_storage_bytes(MlDsa65), 1_963);
			assert_eq!(PqAccount::init_extra_gas(MlDsa65), ML_INIT_GAS);
			assert_eq!(
				PqAccount::init_extra_gas(SlhDsaSha2_192s),
				16 * 48 + 146 * crate::init_storage_bytes(SlhDsaSha2_192s)
			);
			let extra = |attached, init| PqAccount::transaction_extra_gas(MlDsa65, attached, init);
			assert_eq!(extra(false, false), ML_EXTRA_GAS);
			assert_eq!(extra(true, false), ML_EXTRA_GAS + ML_KEY_GAS);
			assert_eq!(extra(true, true), ML_EXTRA_GAS + ML_INIT_GAS);
		});
	}

	#[test]
	fn a_new_pq_account_initializes_with_its_first_ethereum_transaction() {
		new_test_ext().execute_with(|| {
			let key = TestKey::ml(3);
			let who = AccountId::from(crate::pq_address(MlDsa65, &key.public()));
			assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), who, 10_000_000));
			let gas_limit = 21_000 + ML_EXTRA_GAS + ML_INIT_GAS;
			let tx = |nonce: u64| EIP1559Transaction {
				nonce: nonce.into(),
				gas_limit: gas_limit.into(),
				..transfer(who, MlDsa65)
			};

			// The key is required, and the gas limit must cover the init.
			assert_eq!(check(&signed(tx(0), who, &key)), Err(InvalidTransaction::BadSigner.into()));
			let short_gas = EIP1559Transaction { gas_limit: (gas_limit - 1).into(), ..tx(0) };
			assert_eq!(
				check(&signed_with_key(short_gas, who, &key, Some(&key.public()))),
				Err(custom(TransactionValidationError::GasLimitTooLow))
			);
			let other = TestKey::ml(4);
			assert_eq!(
				check(&signed_with_key(tx(0), who, &key, Some(&other.public()))),
				Err(InvalidTransaction::BadSigner.into())
			);

			// With or without the key, the transaction has the same record and hash; but the
			// signature covers the key, so no one else can add it.
			let first = signed_with_key(tx(0), who, &key, Some(&key.public()));
			assert_eq!(
				first.ethereum_transaction(),
				signed(tx(0), who, &key).ethereum_transaction()
			);
			let Call::transact { transaction, signature, .. } = signed(tx(0), who, &key) else {
				unreachable!()
			};
			let added = Call::<Test>::transact {
				transaction,
				signature,
				public: Some(key.public().try_into().unwrap()),
			};
			assert_eq!(check(&added), Err(custom(TransactionValidationError::InvalidSignature)));

			// Receipts hold the block's cumulative gas.
			let cumulative = |index: u32| {
				let (_, _, receipt) = pallet_ethereum::Pending::<Test>::get(index).unwrap();
				let ethereum::ReceiptV4::EIP1559(receipt) = receipt else { panic!("not EIP-1559") };
				assert_eq!(receipt.status_code, 1);
				receipt.used_gas.as_u64()
			};
			let used = |index: u32| {
				cumulative(index) - index.checked_sub(1).map_or(0, |prev| cumulative(prev))
			};
			let before = Balances::free_balance(who);
			assert_ok!(apply(first));
			let header = PqAccountOf::<Test>::get(who).unwrap();
			assert_eq!(header.keys.to_vec(), vec![(MlDsa65, Routine)]);
			assert!(header.ecdsa_disabled);
			assert_eq!(used(0), gas_limit);
			assert_eq!(Balances::free_balance(who), before - gas_limit * GAS_PRICE - VALUE);

			// Later: the attached key pays only its bytes; without it, the usual extra.
			assert_ok!(apply(signed_with_key(tx(1), who, &key, Some(&key.public()))));
			assert_eq!(used(1), 21_000 + ML_EXTRA_GAS + ML_KEY_GAS);
			assert_ok!(apply(signed(tx(2), who, &key)));
			assert_eq!(used(2), 21_000 + ML_EXTRA_GAS);
		});
	}

	#[test]
	fn verify_message_accepts_only_an_enabled_routine_key() {
		new_test_ext().execute_with(|| {
			let ml = TestKey::ml(1);
			let slh = TestKey::slh(2);
			assert_ok!(register(
				ALICE,
				vec![new_key(ALICE, &ml, Routine), new_key(ALICE, &slh, Recovery)]
			));
			let hash = [7u8; 32];
			let msg = [eth::MSG_DOMAIN, &hash].concat();
			let ml_sig = ml.sign(&msg);
			assert!(PqAccount::verify_message(&ALICE, &hash, MlDsa65, &ml_sig));
			assert!(!PqAccount::verify_message(&ALICE, &[8; 32], MlDsa65, &ml_sig));
			assert!(!PqAccount::verify_message(&BOB, &hash, MlDsa65, &ml_sig));
			assert!(!PqAccount::verify_message(&ALICE, &hash, SlhDsaSha2_192s, &slh.sign(&msg)));
			assert_ok!(PqAccount::set_scheme_status(RuntimeOrigin::root(), MlDsa65, false));
			assert!(!PqAccount::verify_message(&ALICE, &hash, MlDsa65, &ml_sig));
		});
	}
}
