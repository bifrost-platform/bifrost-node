//! Built-in default templates and the default flow maps every newly
//! registered product receives (seeded at genesis and by `migrations::v1`).
//!
//! Slot names follow the contract event the recorder observes for that step
//! (`…Bridged` for a CCCP bridge tx, `…Received` for a hook tx with no domain
//! event of its own). Slot ids are contiguous in typical chronological order.
//! Changing a flow means a new template version. A version that only adds
//! optional slots after the last step (`mc-deposit` v2, `mc-redeem` v2 and v3,
//! `mc-redeem-sol` v2) appends them after the previous version's ids; one that
//! adds a step in the middle (`mc-deposit` v3, `mc-deposit-sol` v2) is
//! renumbered, since an instance's stage is its highest completed main slot id.
//! The defaults cover products whose transfer method is CCTP or none. A
//! product that moves assets over CCCP instead (`BRIDGE_CCCP`, e.g. one with a
//! spoke CCTP doesn't reach) is assigned the opt-in [`mc_settle_cccp`] for its
//! settlement flow. A product with a spoke the hub reaches over the
//! MessageGateway instead of CCCP (Solana) is assigned the opt-in `*-sol`
//! templates ([`mc_deposit_sol_v2`], [`mc_redeem_sol_v2`], [`mc_settle_sol`],
//! [`mc_whitelist_sol`]) for its deposit, redeem, settlement and whitelist
//! flows. A product with a spoke InstantSwap is assigned the opt-in
//! [`instant_v2`] for the `instant` flow (no default for that flow at all).
//! Step-by-step recorder guidance lives in
//! `docs/tranche-tx-registry-v3/default-templates.md`.

use crate::{
	slug, Config, DefaultFlows, FlowId, Pallet, ProductModel, SlotDef, SlotId, Template,
	TemplateId, Templates, TrackDef,
};
use frame_support::{traits::Get, weights::Weight, BoundedVec};
use sp_std::{vec, vec::Vec};

// ---- flow ids (product-scoped; bytes16, ASCII left-aligned, zero-padded) ----
pub const FLOW_DEPOSIT: FlowId = slug("deposit"); // 0x6465706f736974000000000000000000
pub const FLOW_REDEEM: FlowId = slug("redeem"); // 0x72656465656d00000000000000000000
pub const FLOW_SETTLEMENT: FlowId = slug("settlement"); // 0x736574746c656d656e74000000000000
pub const FLOW_WHITELIST: FlowId = slug("whitelist"); // 0x77686974656c69737400000000000000
pub const FLOW_RECEIVE: FlowId = slug("receive"); // 0x72656365697665000000000000000000
pub const FLOW_INSTANT: FlowId = slug("instant"); // 0x696e7374616e74000000000000000000

// ---- template ids (name is bytes16, same padding as flow ids) ----
pub const MC_DEPOSIT_V1: TemplateId = TemplateId { name: slug("mc-deposit"), version: 1 }; // 0x6d632d6465706f736974000000000000
pub const MC_REDEEM_V1: TemplateId = TemplateId { name: slug("mc-redeem"), version: 1 }; // 0x6d632d72656465656d00000000000000
pub const MC_DEPOSIT_V2: TemplateId = TemplateId { name: slug("mc-deposit"), version: 2 }; // 0x6d632d6465706f736974000000000000
pub const MC_REDEEM_V2: TemplateId = TemplateId { name: slug("mc-redeem"), version: 2 }; // 0x6d632d72656465656d00000000000000
pub const MC_DEPOSIT_V3: TemplateId = TemplateId { name: slug("mc-deposit"), version: 3 }; // 0x6d632d6465706f736974000000000000
pub const MC_REDEEM_V3: TemplateId = TemplateId { name: slug("mc-redeem"), version: 3 }; // 0x6d632d72656465656d00000000000000
pub const MC_SETTLEMENT_V1: TemplateId = TemplateId { name: slug("mc-settlement"), version: 1 }; // 0x6d632d736574746c656d656e74000000
/// Opt-in settlement template for `BRIDGE_CCCP` products — never a default flow.
pub const MC_SETTLE_CCCP_V1: TemplateId = TemplateId { name: slug("mc-settle-cccp"), version: 1 }; // 0x6d632d736574746c652d636363700000
pub const MC_WHITELIST_V1: TemplateId = TemplateId { name: slug("mc-whitelist"), version: 1 }; // 0x6d632d77686974656c69737400000000
pub const SC_DEPOSIT_V1: TemplateId = TemplateId { name: slug("sc-deposit"), version: 1 }; // 0x73632d6465706f736974000000000000
pub const SC_REDEEM_V1: TemplateId = TemplateId { name: slug("sc-redeem"), version: 1 }; // 0x73632d72656465656d00000000000000
pub const SC_SETTLEMENT_V1: TemplateId = TemplateId { name: slug("sc-settlement"), version: 1 }; // 0x73632d736574746c656d656e74000000
pub const SC_WHITELIST_V1: TemplateId = TemplateId { name: slug("sc-whitelist"), version: 1 }; // 0x73632d77686974656c69737400000000
pub const RECEIVE_V1: TemplateId = TemplateId { name: slug("receive"), version: 1 }; // 0x72656365697665000000000000000000
/// Opt-in templates for products with a MessageGateway (Solana) spoke — never default flows.
pub const MC_DEPOSIT_SOL_V1: TemplateId = TemplateId { name: slug("mc-deposit-sol"), version: 1 }; // 0x6d632d6465706f7369742d736f6c0000
pub const MC_REDEEM_SOL_V1: TemplateId = TemplateId { name: slug("mc-redeem-sol"), version: 1 }; // 0x6d632d72656465656d2d736f6c000000
pub const MC_SETTLE_SOL_V1: TemplateId = TemplateId { name: slug("mc-settle-sol"), version: 1 }; // 0x6d632d736574746c652d736f6c000000
pub const MC_WHITELIST_SOL_V1: TemplateId =
	TemplateId { name: slug("mc-whitelist-sol"), version: 1 }; // 0x6d632d77686974656c6973742d736f6c
pub const MC_DEPOSIT_SOL_V2: TemplateId = TemplateId { name: slug("mc-deposit-sol"), version: 2 }; // 0x6d632d6465706f7369742d736f6c0000
pub const MC_REDEEM_SOL_V2: TemplateId = TemplateId { name: slug("mc-redeem-sol"), version: 2 }; // 0x6d632d72656465656d2d736f6c000000
/// Opt-in template for products with a spoke InstantSwap — never a default flow.
pub const INSTANT_V1: TemplateId = TemplateId { name: slug("instant"), version: 1 }; // 0x696e7374616e74000000000000000000
pub const INSTANT_V2: TemplateId = TemplateId { name: slug("instant"), version: 2 }; // 0x696e7374616e74000000000000000000

fn slot(id: SlotId, name: &str, required: bool) -> SlotDef {
	SlotDef { id, name: BoundedVec::truncate_from(name.as_bytes().to_vec()), required }
}

fn track(name: &str, slots: Vec<SlotDef>) -> TrackDef {
	TrackDef {
		name: BoundedVec::truncate_from(name.as_bytes().to_vec()),
		slots: BoundedVec::truncate_from(slots),
		required_count: 0,
	}
}

fn template(investor_scoped: bool, main: Vec<SlotDef>, tracks: Vec<TrackDef>) -> Template {
	Template {
		investor_scoped,
		main: BoundedVec::truncate_from(main),
		main_required_count: 0,
		tracks: BoundedVec::truncate_from(tracks),
	}
}

/// Multichain deposit. The vault spoke holds the cash until the first round
/// close after `DepositQueued` places every held deposit of that chain in one
/// ROUTE (`BatchRouted`, ref = settlement id) — that placement is recorded on
/// the settlement instance (`hold` lane, plus `hold-cctp` — or `hold-cccp` on
/// a `BRIDGE_CCCP` product's `mc-settle-cccp` — for legs to other chains) and
/// linked from slot 3.
/// No lanes: nothing after queueing is per request until approval.
pub fn mc_deposit() -> Template {
	template(
		true,
		vec![
			slot(0, "DepositRequested", true),
			slot(1, "DepositBridged", false),
			slot(2, "DepositQueued", true),
			slot(3, "BatchRouted", false),
			slot(4, "DepositsApproved", true),
			slot(5, "SettleApplied", true),
		],
		vec![],
	)
}

/// `mc-deposit` v2 = v1 + slot 6 `RequestClaimed`: the vault spoke Manager's
/// `RequestClaimed(requestId, …)` in the claim tx that minted this request's
/// shares (2026-10-19, mainnet deployments only). Optional — seed deposits are
/// never claimed, and the claim usually lands after the instance completed
/// (a closed instance still takes evidence). One claim tx carries one
/// `RequestClaimed` per request it claimed, so the same tx hash appears on
/// several instances.
pub fn mc_deposit_v2() -> Template {
	let mut t = mc_deposit();
	t.main.force_push(slot(6, "RequestClaimed", false));
	t
}

/// Owner refund of a carried request (2026-11-30), slots 8–12 of both
/// `mc-deposit` v3 and `mc-redeem` v3, all optional. The hub refunds a request
/// it keeps carrying (`RequestRefunded`, after which the recorder closes the
/// instance `Failed`), may re-send the message (`RefundResent`), and the
/// REQUEST_REFUND message (kind 17) makes it claimable on the vault spoke
/// (`RequestRefundable`) until the investor takes it back (`RefundClaimed`).
/// Slots 9–12 land after the close; a closed instance still takes evidence.
/// A Solana spoke's `*-sol` v2 has them with `RefundAttested`
/// ([`sol_refund_slots`]).
fn refund_slots() -> [SlotDef; 5] {
	[
		slot(8, "RequestRefunded", false),
		slot(9, "RefundResent", false),
		slot(10, "RefundBridged", false),
		slot(11, "RequestRefundable", false),
		slot(12, "RefundClaimed", false),
	]
}

/// `mc-deposit` v3 = v2 + `DepositCarried` (the hub's price-fixing tx deferred
/// this deposit — one attempt per carried round, linked to that settlement,
/// like `mc-redeem`'s `RedeemCarried`) + the refund slots 8–12 (see
/// [`refund_slots`]). `DepositCarried` comes before approval, so the slots
/// after `BatchRouted` move up by one: approval 5, `SettleApplied` 6,
/// `RequestClaimed` 7.
pub fn mc_deposit_v3() -> Template {
	let mut main = vec![
		slot(0, "DepositRequested", true),
		slot(1, "DepositBridged", false),
		slot(2, "DepositQueued", true),
		slot(3, "BatchRouted", false),
		slot(4, "DepositCarried", false),
		slot(5, "DepositsApproved", true),
		slot(6, "SettleApplied", true),
		slot(7, "RequestClaimed", false),
	];
	main.extend(refund_slots());
	template(true, main, vec![])
}

/// Multichain redeem. Queueing only records the request; the payout is pulled
/// by the round-close batch ROUTE (per chain, not per request — recorded on
/// the settlement instance's `pull` / `hold` lanes) and the request is
/// usually approved one settle later (sooner if its chain already holds
/// enough payout). Every round that defers it leaves a
/// `RedeemCarried` (chain short of payout) or `RedeemHeldForCoverage` (JR
/// coverage) attempt linked to that settlement.
pub fn mc_redeem() -> Template {
	template(
		true,
		vec![
			slot(0, "RedeemRequested", true),
			slot(1, "RedeemBridged", false),
			slot(2, "RedeemQueued", true),
			slot(3, "RedeemCarried", false),
			slot(4, "RedeemHeldForCoverage", false),
			slot(5, "RedeemsApproved", true),
			slot(6, "SettleApplied", true),
		],
		vec![],
	)
}

/// `mc-redeem` v2 = v1 + slot 7 `RequestClaimed`: the claim tx that paid out
/// this request's assets. Same rules as `mc_deposit_v2`'s slot 6.
pub fn mc_redeem_v2() -> Template {
	let mut t = mc_redeem();
	t.main.force_push(slot(7, "RequestClaimed", false));
	t
}

/// `mc-redeem` v3 = v2 + the refund slots 8–12 (see [`refund_slots`]).
pub fn mc_redeem_v3() -> Template {
	let mut t = mc_redeem_v2();
	for s in refund_slots() {
		t.main.force_push(s);
	}
	t
}

/// Multichain settlement. `collect-response` lanes = every spoke asked for a
/// NAV; `finalize` lanes = the chains of the FINALIZE plan (requests + fee
/// chain). The round-close tx sends up to three ROUTEs per chain — payout
/// move (`PayoutMoveOrdered.fromChain`), hold batch and adapter pull
/// (`BatchRouted.fromHold` / `.pulled` > 0) — each its own track with lane =
/// the chain that executes it. A hook tx that burns CCTP declares a `*-cctp`
/// lane for the same chain whose one slot carries a part per burn.
pub fn mc_settlement() -> Template {
	template(
		false,
		vec![
			slot(0, "SettleStarted", true),
			slot(1, "CollectAborted", false),
			slot(9, "Settled", true),
		],
		vec![
			track(
				"collect-response",
				vec![
					slot(2, "CollectBridged", false),
					slot(3, "DepositGateSet", false),
					slot(4, "NavReported", true),
					slot(5, "ResponseBridged", false),
					slot(6, "ResponseChunkApplied", false),
					slot(7, "NavReceived", true),
				],
			),
			track(
				"finalize",
				vec![
					slot(8, "FinalizeStarted", false),
					slot(10, "FinalizeBridged", false),
					slot(11, "SettleApplied", true),
				],
			),
			track(
				"payout-move",
				vec![slot(12, "PayoutRouteBridged", false), slot(13, "PayoutRouteReceived", true)],
			),
			track("payout-move-cctp", vec![slot(14, "PayoutCctpReceived", true)]),
			track(
				"hold",
				vec![slot(15, "HoldRouteBridged", false), slot(16, "HoldRouteReceived", true)],
			),
			track("hold-cctp", vec![slot(17, "HoldCctpReceived", true)]),
			track(
				"pull",
				vec![slot(18, "PullRouteBridged", false), slot(19, "WithdrawRequested", true)],
			),
		],
	)
}

/// Multichain settlement for a product whose transfer method is CCCP
/// (`BRIDGE_CCCP` — every spoke's product asset is the CCCP token). Same as
/// [`mc_settlement`] up to the ROUTE hook txs; a leg to another chain then
/// leaves the sending spoke as a CCCP BRIDGE message (`CccpBridgeSent`), the
/// hub Orchestrator relays it in its hook tx (`BridgeRelayed`) and the
/// destination spoke's hook tx lands it (`CccpBridgeReceived`). Each move is
/// two CCCP messages (sender → hub → destination), so a `*-cccp` lane — lane =
/// the SENDING chain, declared by a ROUTE hook tx that emits `CccpBridgeSent`
/// — carries a part per `CccpBridgeSent` on every slot. A leg below the hub
/// route's minimum stays put (`BridgeKeptLocal`) and is not a part.
pub fn mc_settle_cccp() -> Template {
	template(
		false,
		vec![
			slot(0, "SettleStarted", true),
			slot(1, "CollectAborted", false),
			slot(9, "Settled", true),
		],
		vec![
			track(
				"collect-response",
				vec![
					slot(2, "CollectBridged", false),
					slot(3, "DepositGateSet", false),
					slot(4, "NavReported", true),
					slot(5, "ResponseBridged", false),
					slot(6, "ResponseChunkApplied", false),
					slot(7, "NavReceived", true),
				],
			),
			track(
				"finalize",
				vec![
					slot(8, "FinalizeStarted", false),
					slot(10, "FinalizeBridged", false),
					slot(11, "SettleApplied", true),
				],
			),
			track(
				"payout-move",
				vec![slot(12, "PayoutRouteBridged", false), slot(13, "PayoutRouteReceived", true)],
			),
			track(
				"payout-move-cccp",
				vec![
					slot(14, "PayoutHubBridged", false),
					slot(15, "PayoutBridgeRelayed", false),
					slot(16, "PayoutDstBridged", false),
					slot(17, "PayoutCccpBridgeReceived", true),
				],
			),
			track(
				"hold",
				vec![slot(18, "HoldRouteBridged", false), slot(19, "HoldRouteReceived", true)],
			),
			track(
				"hold-cccp",
				vec![
					slot(20, "HoldHubBridged", false),
					slot(21, "HoldBridgeRelayed", false),
					slot(22, "HoldDstBridged", false),
					slot(23, "HoldCccpBridgeReceived", true),
				],
			),
			track(
				"pull",
				vec![slot(24, "PullRouteBridged", false), slot(25, "WithdrawRequested", true)],
			),
		],
	)
}

/// Multichain whitelist grant/revoke, scoped to the investor it targets
/// (`investor = who`, `scope = vault`). The message goes to the one chain the
/// vault lives on, so there are no lanes.
pub fn mc_whitelist() -> Template {
	template(
		true,
		vec![
			slot(0, "WhitelistRequested", true),
			slot(1, "WhitelistBridged", false),
			slot(2, "WhitelistApplied", true),
		],
		vec![],
	)
}

// ---- MessageGateway (Solana) spokes, opt-in ----
//
// A gateway message has no Socket tx: each attester posts its signature on the
// hub (`MessageGateway.attest` → `Attested(digest, attester, srcChain,
// dstChain, nonce, sig)`, one tx per attester, several messages per tx) and the
// relayer delivers in the tx that emits the domain event (hub `deliver` →
// `GatewayDelivered` + the Valuation event; Solana `deliver_*` → the spoke
// event). So each `*-sol` template is its `mc-*` counterpart plus an optional
// `<message>Attested` slot right after every `<message>Bridged` slot,
// renumbered in order. A gateway lane fills `*Attested` (`chain_id` = hub, one
// attempt per message — its first attester tx; FINALIZE chunks carry their part like
// `FinalizeBridged`) and leaves `*Bridged` empty; a CCCP lane of the same
// product does the opposite. A Solana spoke is CCTP or NONE only, so no CCCP
// relay tracks. Solana's own keeper txs (`allocate`, `drain_payout_async`,
// buffered-FINALIZE staging) name no round or request and get no slot.

/// [`mc_deposit_v2`] with `DepositAttested` — the DEPOSIT_REQUEST envelope
/// (`src` = the vault chain, `nonce` = its outbox seq) attested on the hub.
pub fn mc_deposit_sol() -> Template {
	template(
		true,
		vec![
			slot(0, "DepositRequested", true),
			slot(1, "DepositBridged", false),
			slot(2, "DepositAttested", false),
			slot(3, "DepositQueued", true),
			slot(4, "BatchRouted", false),
			slot(5, "DepositsApproved", true),
			slot(6, "SettleApplied", true),
			slot(7, "RequestClaimed", false),
		],
		vec![],
	)
}

/// [`mc_redeem_v2`] with `RedeemAttested`.
pub fn mc_redeem_sol() -> Template {
	template(
		true,
		vec![
			slot(0, "RedeemRequested", true),
			slot(1, "RedeemBridged", false),
			slot(2, "RedeemAttested", false),
			slot(3, "RedeemQueued", true),
			slot(4, "RedeemCarried", false),
			slot(5, "RedeemHeldForCoverage", false),
			slot(6, "RedeemsApproved", true),
			slot(7, "SettleApplied", true),
			slot(8, "RequestClaimed", false),
		],
		vec![],
	)
}

/// The owner-refund slots of the `*-sol` v2 templates, 9–14: [`refund_slots`]
/// with `RefundAttested` right after `RefundBridged` — the REQUEST_REFUND
/// envelope (`src` = hub, `dst` = the Solana chain, `nonce` = the hub
/// gateway's) attested on the hub. On a Solana vault chain `RequestRefundable`
/// is `deliver_refund` (the deposit's USDC moves to the product's refund
/// account) and `RefundClaimed` is `claim_refund`.
fn sol_refund_slots() -> [SlotDef; 6] {
	[
		slot(9, "RequestRefunded", false),
		slot(10, "RefundResent", false),
		slot(11, "RefundBridged", false),
		slot(12, "RefundAttested", false),
		slot(13, "RequestRefundable", false),
		slot(14, "RefundClaimed", false),
	]
}

/// [`mc_deposit_v3`] with `DepositAttested` and `RefundAttested`: v1 with
/// `DepositCarried` before approval (5, so v1's 5–7 move up to 6–8) and the
/// refund slots 9–14 ([`sol_refund_slots`]).
pub fn mc_deposit_sol_v2() -> Template {
	let mut main = vec![
		slot(0, "DepositRequested", true),
		slot(1, "DepositBridged", false),
		slot(2, "DepositAttested", false),
		slot(3, "DepositQueued", true),
		slot(4, "BatchRouted", false),
		slot(5, "DepositCarried", false),
		slot(6, "DepositsApproved", true),
		slot(7, "SettleApplied", true),
		slot(8, "RequestClaimed", false),
	];
	main.extend(sol_refund_slots());
	template(true, main, vec![])
}

/// [`mc_redeem_v3`] with `RedeemAttested` and `RefundAttested`: v1 + the
/// refund slots 9–14 ([`sol_refund_slots`]).
pub fn mc_redeem_sol_v2() -> Template {
	let mut t = mc_redeem_sol();
	for s in sol_refund_slots() {
		t.main.force_push(s);
	}
	t
}

/// [`mc_settlement`] with `CollectAttested`, `ResponseAttested`,
/// `FinalizeAttested` and the three ROUTE `*Attested`. On a Solana lane the
/// hook slots are `deliver_collect` (`DepositGateSet`, vault chains only),
/// `respond` (`NavReported`, always one RESPONSE chunk), `deliver_finalize` /
/// `buffer_execute_finalize` (`SettleApplied`) and `deliver_route`
/// (`RouteApplied` + one `CctpSent` per remote chain, or `WithdrawRequested`);
/// a CCTP arrival on Solana is `receive_cctp` (`CctpReceived`).
pub fn mc_settle_sol() -> Template {
	template(
		false,
		vec![
			slot(0, "SettleStarted", true),
			slot(1, "CollectAborted", false),
			slot(11, "Settled", true),
		],
		vec![
			track(
				"collect-response",
				vec![
					slot(2, "CollectBridged", false),
					slot(3, "CollectAttested", false),
					slot(4, "DepositGateSet", false),
					slot(5, "NavReported", true),
					slot(6, "ResponseBridged", false),
					slot(7, "ResponseAttested", false),
					slot(8, "ResponseChunkApplied", false),
					slot(9, "NavReceived", true),
				],
			),
			track(
				"finalize",
				vec![
					slot(10, "FinalizeStarted", false),
					slot(12, "FinalizeBridged", false),
					slot(13, "FinalizeAttested", false),
					slot(14, "SettleApplied", true),
				],
			),
			track(
				"payout-move",
				vec![
					slot(15, "PayoutRouteBridged", false),
					slot(16, "PayoutRouteAttested", false),
					slot(17, "PayoutRouteReceived", true),
				],
			),
			track("payout-move-cctp", vec![slot(18, "PayoutCctpReceived", true)]),
			track(
				"hold",
				vec![
					slot(19, "HoldRouteBridged", false),
					slot(20, "HoldRouteAttested", false),
					slot(21, "HoldRouteReceived", true),
				],
			),
			track("hold-cctp", vec![slot(22, "HoldCctpReceived", true)]),
			track(
				"pull",
				vec![
					slot(23, "PullRouteBridged", false),
					slot(24, "PullRouteAttested", false),
					slot(25, "WithdrawRequested", true),
				],
			),
		],
	)
}

/// [`mc_whitelist`] with `WhitelistAttested`; on Solana `WhitelistApplied` is
/// `deliver_whitelist`.
pub fn mc_whitelist_sol() -> Template {
	template(
		true,
		vec![
			slot(0, "WhitelistRequested", true),
			slot(1, "WhitelistBridged", false),
			slot(2, "WhitelistAttested", false),
			slot(3, "WhitelistApplied", true),
		],
		vec![],
	)
}

/// Single-chain deposit — Manager and Valuation live on the product's own
/// chain, no messaging. SYNC orders approve in the request tx (the approval
/// is logged before `DepositRequested`; record the opening event first),
/// ASYNC ones in a later `settle*` tx.
pub fn sc_deposit() -> Template {
	template(
		true,
		vec![slot(0, "DepositRequested", true), slot(1, "DepositsApproved", true)],
		vec![],
	)
}

/// Single-chain redeem. `RedeemInitiated` is the ASYNC first `settle` that
/// started adapter withdrawals still pending.
pub fn sc_redeem() -> Template {
	template(
		true,
		vec![
			slot(0, "RedeemRequested", true),
			slot(1, "RedeemInitiated", false),
			slot(2, "RedeemsApproved", true),
		],
		vec![],
	)
}

/// Single-chain settlement round — one `Settled` per round id; it opens and
/// completes the instance. Approvals are recorded on the request instances.
pub fn sc_settlement() -> Template {
	template(false, vec![slot(0, "Settled", true)], vec![])
}

pub fn sc_whitelist() -> Template {
	template(true, vec![slot(0, "WhitelistApplied", true)], vec![])
}

/// A claim — opens and completes in one attestation. The one slot covers both
/// `DepositReceived` and `RedeemReceived` (the kind goes in the instance
/// metadata), shared by both product models.
pub fn receive() -> Template {
	template(true, vec![slot(0, "Received", true)], vec![])
}

/// A spoke InstantSwap swap at the last confirmed share price — opens and
/// completes in one attestation, nothing reaches the hub. The one slot covers
/// both `InstantDeposit` and `InstantWithdraw` (the kind goes in the instance
/// metadata). Only products with an InstantSwap deployed are assigned it.
pub fn instant() -> Template {
	template(true, vec![slot(0, "Swapped", true)], vec![])
}

/// [`instant`] with the same one slot; only the instance metadata changes.
/// `Swapped` also covers the partner path (`InstantDepositPartner` /
/// `InstantWithdrawPartner`, which pay a partner's wrapped token instead of
/// the share), and the metadata appends `bytes32 partnerToken` (zero on the
/// plain path). The version is how a reader picks the layout: an instance is
/// pinned to the template it opened on (`Instance::template`).
pub fn instant_v2() -> Template {
	instant()
}

pub fn templates() -> Vec<(TemplateId, Template)> {
	vec![
		(MC_DEPOSIT_V1, mc_deposit()),
		(MC_REDEEM_V1, mc_redeem()),
		(MC_DEPOSIT_V2, mc_deposit_v2()),
		(MC_REDEEM_V2, mc_redeem_v2()),
		(MC_DEPOSIT_V3, mc_deposit_v3()),
		(MC_REDEEM_V3, mc_redeem_v3()),
		(MC_SETTLEMENT_V1, mc_settlement()),
		(MC_SETTLE_CCCP_V1, mc_settle_cccp()),
		(MC_WHITELIST_V1, mc_whitelist()),
		(SC_DEPOSIT_V1, sc_deposit()),
		(SC_REDEEM_V1, sc_redeem()),
		(SC_SETTLEMENT_V1, sc_settlement()),
		(SC_WHITELIST_V1, sc_whitelist()),
		(RECEIVE_V1, receive()),
		(MC_DEPOSIT_SOL_V1, mc_deposit_sol()),
		(MC_REDEEM_SOL_V1, mc_redeem_sol()),
		(MC_SETTLE_SOL_V1, mc_settle_sol()),
		(MC_WHITELIST_SOL_V1, mc_whitelist_sol()),
		(MC_DEPOSIT_SOL_V2, mc_deposit_sol_v2()),
		(MC_REDEEM_SOL_V2, mc_redeem_sol_v2()),
		(INSTANT_V1, instant()),
		(INSTANT_V2, instant_v2()),
	]
}

pub fn default_flows() -> Vec<(ProductModel, FlowId, TemplateId)> {
	vec![
		(ProductModel::Multichain, FLOW_DEPOSIT, MC_DEPOSIT_V3),
		(ProductModel::Multichain, FLOW_REDEEM, MC_REDEEM_V3),
		(ProductModel::Multichain, FLOW_SETTLEMENT, MC_SETTLEMENT_V1),
		(ProductModel::Multichain, FLOW_WHITELIST, MC_WHITELIST_V1),
		(ProductModel::Multichain, FLOW_RECEIVE, RECEIVE_V1),
		(ProductModel::SingleChain, FLOW_DEPOSIT, SC_DEPOSIT_V1),
		(ProductModel::SingleChain, FLOW_REDEEM, SC_REDEEM_V1),
		(ProductModel::SingleChain, FLOW_SETTLEMENT, SC_SETTLEMENT_V1),
		(ProductModel::SingleChain, FLOW_WHITELIST, SC_WHITELIST_V1),
		(ProductModel::SingleChain, FLOW_RECEIVE, RECEIVE_V1),
	]
}

/// Registers every built-in template that isn't registered yet, and fills in
/// every default flow not already set. Idempotent; never overwrites. Returns
/// the weight used and how many templates were newly registered.
pub fn seed<T: Config>() -> (Weight, u32) {
	let db = T::DbWeight::get();
	let (mut weight, registered) = register_templates::<T>();
	for (model, flow_id, template) in default_flows() {
		weight = weight.saturating_add(db.reads_writes(1, 1));
		DefaultFlows::<T>::mutate(model, |defaults| {
			if !defaults.contains_key(&flow_id) {
				let _ = defaults.try_insert(flow_id, template);
			}
		});
	}
	(weight, registered)
}

/// Registers every built-in template that isn't registered yet; leaves the
/// default flow maps alone. Returns the weight used and how many templates
/// were newly registered.
pub fn register_templates<T: Config>() -> (Weight, u32) {
	let db = T::DbWeight::get();
	let mut weight = Weight::zero();
	let mut registered = 0u32;
	for (id, template) in templates() {
		weight = weight.saturating_add(db.reads(1));
		if Templates::<T>::contains_key(id) {
			continue;
		}
		let template = Pallet::<T>::finalize_template(template)
			.expect("built-in default templates are well-formed; qed");
		Templates::<T>::insert(id, template);
		registered = registered.saturating_add(1);
		weight = weight.saturating_add(db.writes(1));
	}
	(weight, registered)
}
