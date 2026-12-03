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
        kind = if source =~ ~r/^\s*apps_path:/m, do: :umbrella, else: :mix
        [%Project{kind: kind, path: root}]

      {:error, _} ->
        []
    end
  end

  defp rebar3(root) do
    if File.regular?(Path.join(root, "rebar.config")),
      do: [%Project{kind: :rebar3, path: root}],
      else: []
  end
end
