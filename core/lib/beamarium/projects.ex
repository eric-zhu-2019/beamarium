defmodule Beamarium.Projects do
  @moduledoc """
  One `Beamarium.ProjectNode` per project, found by project path.
  """
  require Logger

  alias Beamarium.ProjectNode

  def child_spec(_) do
    %{
      id: __MODULE__,
      type: :supervisor,
      start: {Supervisor, :start_link, [children(), [strategy: :rest_for_one]]}
    }
  end

  defp children do
    [
      Beamarium.NodeRegistry,
      {Registry, keys: :unique, name: Beamarium.ProjectNodes},
      {DynamicSupervisor, name: __MODULE__.Supervisor, strategy: :one_for_one}
    ]
  end

  @doc """
  Starts a `ProjectNode` for each project that has none, and has every project's node send
  its state to `notify`.
  """
  def open(root, projects, notify) do
    for %{path: path, kind: kind} <- projects do
      opts = [root: root, project: path, kind: kind, notify: notify]

      case DynamicSupervisor.start_child(__MODULE__.Supervisor, {ProjectNode, opts}) do
        {:ok, _} -> :ok
        {:error, {:already_started, _}} -> ProjectNode.announce(path, notify)
        {:error, reason} -> Logger.error("no node state for #{path}: #{inspect(reason)}")
      end
    end

    :ok
  end
end
