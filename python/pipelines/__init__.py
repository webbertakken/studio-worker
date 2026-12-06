"""Pipelines the torch runner runs: one module per model, each with `prepare(request)` and
`run(request, stage)`, which returns its `MEASURE` (`triangles` of a mesh, `tokens` of a drawing)
(docs/engines/torch.md)."""
