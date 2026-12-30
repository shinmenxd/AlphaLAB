# SPC Lab

Open **Laboratory → SPC Lab** in the local AlphaLAB build. This workspace supports manual research and review. Its outputs are local estimates.

## Research workflow

1. Add an authorized model and version in **LLM Integration**. SPC uses the existing provider dispatch and request budgets. Confirm that the research material is permitted to be sent to the selected provider.
2. Select a public research topic and generate a prompt, or enter your own. Test it with up to three independent runs per selected model. Each call starts without chat history or BRAIN catalog, Alpha, or account data. The results show the returned model, token usage when reported, latency, and instrument and direction agreement relative to the first run. Cancel stops the batch from issuing additional requests. A provider may already have accepted the in-flight request.
3. Choose a run or paste exact prediction JSON. Import a permitted public or licensed equity reference as a JSON array with `isin`, `mic`, `ticker`, `equity`, `region`, and `sector`. Record the source and its as-of date. The validator requires a unique matching equity and ticker in that reference as well as a valid ISIN check digit. The source must be independently trusted and current for the research date.
4. Validate and save the package. The local database preserves the exact output JSON alongside the prompt, named model version, frequency, proposed weight, reference provenance, validation summary, and creation time. Export the package for manual review.
5. Select saved packages to estimate instrument overlap, segment coverage, and the combined weighted confidence signal. Weight zero is inactive. The editable research thresholds use the supplied brief as initial values. They do not establish official eligibility.

## Historical comparison

Import dated historical or prospective-paper daily decimal returns as an array of `{ "name": "...", "observations": [["YYYY-MM-DD", 0.01]] }` records. AlphaLAB aligns only dates present in every series. Results include compounded and monthly returns, maximum drawdown, hit rate, and pairwise return correlations. Annualized Sharpe and Sortino use 252 trading days and require at least 30 shared observations.

An optional training cutoff fits normalized inverse-volatility weights using the earlier dates only, then compares those frozen weights with an equal-weight baseline on the same later dates. It requires 30 training observations and at least 10 holdout observations. This is a comparison of imported return series. Supply costs within the series if needed and use your own point-in-time execution and corporate-action methodology.

## Integration and limits

- The [SPC competition page](https://platform.worldquantbrain.com/competition/spc) did not expose readable rules in the public response. The [SPC support category](https://support.worldquantbrain.com/hc/en-us/categories/41681062887191) was inaccessible through the documentation lookup. Official thresholds, Genius boosts and eligibility are unverified.
- No authorized SPC execution, submission, allocation or leaderboard endpoint was verified. Use manual import and export. There is no automatic submission, enrollment or official weight mutation.
- The lab consumes user-supplied reference data instead of provisioning a security master, market prices, search access or portfolio positions. It cannot independently verify reference provenance or issuer identity from the checksum.
- Model runs support a configurable output cap from 256 to 8,192 tokens. AlphaLAB conservatively checks the request against the 32,000-token research budget before sending it. Gemini and Anthropic receive zero-temperature settings for SPC requests; compatible providers may use their defaults. Cost reporting uses provider-reported tokens when available. Search and reproducibility depend on the provider. There is no guaranteed dollar cost estimate or deterministic result.
- The lab does not run a price-based backtest, create official rank histories, award research scores from missing data, or run an autonomous optimization loop. Its historical optimizer compares equal weights and training-only inverse-volatility weights.
