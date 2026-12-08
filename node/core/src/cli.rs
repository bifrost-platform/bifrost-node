use bifrost_common_node::cli_opt::{BackendType, EthApi};
use sc_cli::RunCmd;

#[derive(Debug, clap::Parser)]
pub struct Cli {
	#[clap(subcommand)]
	pub subcommand: Option<Subcommand>,

	#[clap(flatten)]
	pub run: RunCmd,

	#[clap(long)]
	pub sealing: bool,

	/// Enable EVM tracing & Txpool module. ex) --ethapi=debug,trace,txpool
	#[clap(long, value_delimiter = ',')]
	pub ethapi: Vec<EthApi>,

	/// Number of concurrent tracing tasks.
	#[clap(long, default_value = "500")]
	pub ethapi_max_permits: u32,

	/// Maximum number of trace entries a single request of `trace_filter` is allowed to return.
	#[clap(long, default_value = "500")]
	pub ethapi_trace_max_count: u32,

	/// Duration (in seconds) after which the cache of `trace_filter` for a given block will be
	/// discarded.
	#[clap(long, default_value = "300")]
	pub ethapi_trace_cache_duration: u64,

	/// Size in bytes of the LRU cache for block data.
	#[clap(long, default_value = "100000000")]
	pub eth_log_block_cache: usize,

	/// Size in bytes of the LRU cache for transaction statuses data.
	#[clap(long, default_value = "100000000")]
	pub eth_statuses_cache: usize,

	/// Maximum number of logs in a query.
	#[clap(long, default_value = "10000")]
	pub max_past_logs: u32,

	/// Maximum block range for eth_getLogs.
	#[clap(long, default_value = "4294967295")]
	pub max_block_range: u32,

	/// Timeout for eth logs query RPCs in seconds. (default 10)
	#[clap(long, default_value = "10")]
	pub logs_request_timeout: u64,

	/// Maximum allowed gas limit for eth_call/eth_estimateGas will be
	/// `block.gas_limit * execute_gas_limit_multiplier`. (default 10)
	#[clap(long, default_value = "10")]
	pub execute_gas_limit_multiplier: u64,

	/// Maximum number of existing storage slots an eth_call `state` override may clear in one
	/// request, summed over all overridden accounts. Larger requests are rejected (callers can
	/// use `stateDiff` instead); 0 allows `state` only on accounts without storage. (default 10000)
	#[clap(long, default_value = "10000")]
	pub state_override_max_storage_keys: u32,

	/// Maximum bytes of logs kept for `eth_subscribe("logs")` and `eth_getFilterChanges` (last
	/// 128 blocks at most). A single block may use all of it; a block whose logs exceed it closes
	/// every logs subscription and filter, so keep it above a full block's logs. (default 512 MiB)
	// 0 would fall back to upstream's 4 MiB per-block cap, the limit this option exists to lift.
	#[clap(
		long,
		default_value = "536870912",
		value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
	)]
	pub logs_journal_max_total_bytes: usize,

	/// Maximum fee history cache size.
	#[clap(long, default_value = "2048")]
	pub fee_history_limit: u64,

	/// Size in bytes of data a raw tracing request is allowed to use.
	/// Bound the size of memory, stack and storage data.
	#[clap(long, default_value = "20000000")]
	pub tracing_raw_max_memory_usage: usize,

	/// Sets the frontier backend type (KeyValue or Sql)
	#[arg(long, value_enum, ignore_case = true, default_value_t = BackendType::default())]
	pub frontier_backend_type: BackendType,

	// Sets the SQL backend's pool size.
	#[arg(long, default_value = "100")]
	pub frontier_sql_backend_pool_size: u32,

	/// Sets the SQL backend's query timeout in number of VM ops.
	#[arg(long, default_value = "10000000")]
	pub frontier_sql_backend_num_ops_timeout: u32,

	/// Sets the SQL backend's auxiliary thread limit.
	#[arg(long, default_value = "4")]
	pub frontier_sql_backend_thread_count: u32,

	/// Sets the SQL backend's query timeout in number of VM ops.
	/// Default value is 200MB.
	#[arg(long, default_value = "209715200")]
	pub frontier_sql_backend_cache_size: u64,
}

#[derive(Debug, clap::Subcommand)]
pub enum Subcommand {
	/// Key management cli utilities
	#[clap(subcommand)]
	Key(sc_cli::KeySubcommand),

	/// Export a chain specification.
	ExportChainSpec(sc_cli::ExportChainSpecCmd),

	/// Validate blocks.
	CheckBlock(sc_cli::CheckBlockCmd),

	/// Export blocks.
	ExportBlocks(sc_cli::ExportBlocksCmd),

	/// Export the state of a given block into a chain spec.
	ExportState(sc_cli::ExportStateCmd),

	/// Import blocks.
	ImportBlocks(sc_cli::ImportBlocksCmd),

	/// Remove the whole chain.
	PurgeChain(sc_cli::PurgeChainCmd),

	/// Revert the chain to a previous state.
	Revert(sc_cli::RevertCmd),

	/// The custom benchmark subcommand benchmarking runtime pallets.
	#[clap(subcommand)]
	Benchmark(frame_benchmarking_cli::BenchmarkCmd),
}

#[cfg(test)]
mod tests {
	use super::*;
	use clap::Parser;

	#[test]
	fn logs_journal_max_total_bytes_rejects_zero() {
		let parse = |bytes: &str| {
			Cli::try_parse_from(["bifrost-node", "--logs-journal-max-total-bytes", bytes])
		};
		assert!(parse("0").is_err());
		assert_eq!(parse("1").unwrap().logs_journal_max_total_bytes, 1);
		let default = Cli::try_parse_from(["bifrost-node"]).unwrap();
		assert_eq!(default.logs_journal_max_total_bytes, 512 * 1024 * 1024);
	}
}
