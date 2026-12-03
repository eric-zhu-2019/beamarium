defmodule Beamarium.Workspace do
  @moduledoc "Finds the Mix and rebar3 projects at a workspace root."

  alias Beamarium.Protocol.Project

  def detect(root) do
    mix(root) ++ rebar3(root)
  end

  defp mix(root) do
    mix_exs = Path.join(root, "mix.exs")

    case File.read(mix_exs) do
      {:ok, source} ->
        kind = if umbrella?(source), do: :umbrella, else: :mix
        [%Project{kind: kind, path: root}]

      {:error, _} ->
        []
    end
  end

  # Parses mix.exs without evaluating it. Comments and strings are not keyword pairs, so only a
  # real `apps_path:` key counts.
  defp umbrella?(source) do
    case Code.string_to_quoted(source) do
      {:ok, ast} ->
        {_, found} =
          Macro.prewalk(ast, false, fn
            {:apps_path, _} = node, _ -> {node, true}
            node, found -> {node, found}
          end)

        found

      {:error, _} ->
        false
    end
  end

  defp rebar3(root) do
    if File.regular?(Path.join(root, "rebar.config")),
      do: [%Project{kind: :rebar3, path: root}],
      else: []
  end
end
