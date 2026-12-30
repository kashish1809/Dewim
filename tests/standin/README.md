Small stand-ins for `comm`, `IPython` and `ipywidgets`, for tests on machines
without them. They send and expect the same messages as the real packages
(widget protocol 2.1, ipywidgets 8.1) and hook into Jupyter at the same places,
but have only a few widgets and little checking. `tests/widgets.mjs` tests with
the real packages.
