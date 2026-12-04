defmodule Beamarium.NodeCase do
  @moduledoc """
  Starts real project nodes from a copy of a fixture, compiled once per test module, and
  stops every node a test started.
  """
  import ExUnit.Assertions

  alias Beamarium.{NodeRegistry, ProjectNode, Projects}

  @fixtures Path.expand("../../../fixtures", __DIR__)

  @doc "A compiled copy of `fixture` in a fresh folder that is removed after the module."
  def compiled_copy(fixture) do
    root = Path.join(System.tmp_dir!(), "bm-node-#{System.unique_integer([:positive])}")
    File.mkdir_p!(root)
    File.cp_r!(Path.join(@fixtures, fixture), Path.join(root, fixture))
    project = Path.join(root, fixture)
    {_, 0} = System.cmd("mix", ["compile"], cd: project, env: [{"MIX_ENV", "dev"}])
    {root, project}
  end

  def open(root, project, kind \\ :mix) do
    Projects.open(root, [%{path: project, kind: kind}], self())
    await_state(project, [:stopped, :booting])
  end

  @doc "Waits for `project`'s next state notification whose `:state` is one of `states`."
  def await_state(project, states, timeout \\ 60_000) do
    receive do
      {:node_state, ^project, %{state: state} = shown} ->
        if state in states, do: shown, else: await_state(project, states, timeout)
    after
      timeout -> flunk("no #{inspect(states)} state for #{project} within #{timeout} ms")
    end
  end

  def start_up(project) do
    ProjectNode.start(project, [])
    await_state(project, [:booting])
    up = await_state(project, [:up, :exited])
    assert %{state: :up} = up
    up
  end

  def os_pid(root, project), do: NodeRegistry.lookup(root, project).os_pid

  @doc "Stops `project`'s node and its state machine, and waits until its OS process is gone."
  def stop(root, project) do
    pid = NodeRegistry.lookup(root, project)

    case Registry.lookup(Beamarium.ProjectNodes, project) do
      [{statem, _}] ->
        ProjectNode.stop(project)
        # A call after the cast returns once the cast is handled.
        :sys.get_state(statem)
        DynamicSupervisor.terminate_child(Projects.Supervisor, statem)

      [] ->
        :ok
    end

    # A state machine that failed to start cannot stop its node, so a test that broke it
    # still leaves nothing running.
    with %{os_pid: os_pid, node: node} when is_integer(os_pid) <- pid do
      {command, _} = System.cmd("ps", ["-o", "command=", "-p", "#{os_pid}"])
      short = hd(String.split(node, "@"))
      if command =~ short, do: System.cmd("kill", ["#{os_pid}"], stderr_to_stdout: true)
      await_gone(os_pid, 100)
    end

    # A state machine ended while its node was stopping leaves the entry for a later core.
    NodeRegistry.delete(root, project)
  end

  def await_gone(_os_pid, 0), do: flunk("the node's OS process did not exit")

  def await_gone(os_pid, tries) do
    case System.cmd("kill", ["-0", "#{os_pid}"], stderr_to_stdout: true) do
      {_, 0} ->
        Process.sleep(100)
        await_gone(os_pid, tries - 1)

      _ ->
        :ok
    end
  end
end
