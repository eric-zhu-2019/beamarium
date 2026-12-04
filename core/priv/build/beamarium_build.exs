# Compiles the Mix project in the current folder the way `mix compile` does, and writes what
# Beamarium needs as an Erlang term to the file named by the first argument: the status, the
# diagnostics with paths relative to the project, and the ebin folders of the project's own
# apps. Runs under the project's own Elixir, so it uses only Mix's public API.

[out] = System.argv()

Mix.start()

result =
  Mix.Project.in_project(:beamarium_build, ".", fn _ ->
    Mix.Task.run("loadconfig")

    # An umbrella returns one result per app.
    results =
      case Mix.Task.run("compile", ["--return-errors"]) do
        results when is_list(results) -> results
        result -> [result]
      end

    status = if Enum.any?(results, &match?({:error, _}, &1)), do: :error, else: :ok

    diagnostics =
      Enum.flat_map(results, fn
        {_, d} when is_list(d) -> d
        _ -> []
      end)

    apps =
      if Mix.Project.umbrella?(),
        do: Map.keys(Mix.Project.apps_paths()),
        else: [Mix.Project.config()[:app]]

    ebins =
      Enum.map(apps, &Path.join([Mix.Project.build_path(), "lib", Atom.to_string(&1), "ebin"])) ++
        [Mix.Project.consolidation_path()]

    diagnostics =
      for d <- diagnostics do
        {line, column} =
          case d.position do
            {line, column} -> {line, column}
            line -> {line, nil}
          end

        %{
          file: d.file && Path.relative_to(Path.expand(d.file), File.cwd!()),
          line: line,
          column: column,
          severity: d.severity,
          message: IO.chardata_to_string(d.message)
        }
      end

    %{status: status, diagnostics: diagnostics, ebins: Enum.filter(ebins, &File.dir?/1)}
  end)

File.write!(out, :erlang.term_to_binary(result))
