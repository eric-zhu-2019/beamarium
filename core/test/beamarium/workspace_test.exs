defmodule Beamarium.WorkspaceTest do
  use ExUnit.Case, async: true

  alias Beamarium.Protocol.Project
  alias Beamarium.Workspace

  @fixtures Path.expand("../../../fixtures", __DIR__)

  for {dir, kind} <- [toy_mix: :mix, toy_umbrella: :umbrella, toy_rebar3: :rebar3] do
    test "#{dir} is one #{kind} project" do
      root = Path.join(@fixtures, unquote(to_string(dir)))
      assert Workspace.detect(root) == [%Project{kind: unquote(kind), path: root}]
    end
  end

  test "a folder with no project file has no projects" do
    assert Workspace.detect(Path.join(@fixtures, "no_project")) == []
  end
end
