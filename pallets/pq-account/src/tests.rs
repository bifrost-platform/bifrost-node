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
		let poor = 3;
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
		assert_eq!(pop, [POP_DOMAIN, genesis.as_bytes(), &ALICE.to_le_bytes()].concat());

		let auth =
			PqAccount::auth_message(&ALICE, 7, &AuthAction::Remove { scheme: SlhDsaSha2_192s });
		let expected =
			[AUTH_DOMAIN, genesis.as_bytes(), &ALICE.to_le_bytes(), &7u32.to_le_bytes(), &[1, 2]]
				.concat();
		assert_eq!(auth, expected);
	});
}
