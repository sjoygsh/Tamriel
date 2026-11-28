"""Training pipeline for the LTR scorer.

This subpackage contains tools to:
  1. Scrape ground-truth (name -> mod_id) pairs from Wabbajack modlists
     and Nexus Collections.
  2. Materialize a labelled training set by re-running our own search +
     metadata fetch for each pair (label=1 for the true match, 0 for
     other top-N candidates).
  3. Train a LightGBM LambdaRank model.

Everything in here is dev-time only; the runtime app does not import this
subpackage. Heavy dependencies (lightgbm, requests for bulk scraping) are
declared in the optional [ml] extra of pyproject.toml.
"""
