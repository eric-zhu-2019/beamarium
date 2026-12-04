defmodule Beamarium.AgentTest do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.{Agent, ProjectNode, Projects}

  @moduletag timeout: 180_000

  setup_all do
    {root, project} = compiled_copy("toy_mix")
    on_exit(fn -> File.rm_rf!(root) end)
    %{root: root, project: project}
  end

  setup %{root: root, project: project} do
    on_exit(fn -> stop(root, project) end)
    open(root, project)
    %{node: node} = start_up(project)
    %{node: String.to_atom(node)}
  end

  test "a second injection skips compiling", %{node: node} do
    true = :erpc.call(node, :code, :delete, [:beamarium_agent])
    :erpc.call(node, :code, :purge, [:beamarium_agent])

    assert Agent.inject(node) == {:ok, :compiled}
    assert Agent.inject(node) == {:ok, :skipped}
  end

  test "a state holding a 10 MB binary renders under the size limit", %{node: node} do
    for {fun, args} <- [{:copy, [<<0>>, 10_000_000]}, {:copy, ["a", 10_000_000]}] do
      {:ok, pid} = :erpc.call(node, Elixir.Agent, :start, [:binary, fun, args])
      pid = List.to_string(:erpc.call(node, :erlang, :pid_to_list, [pid]))

      {micros, {:ok, detail}} = :timer.tc(fn -> Agent.proc_detail(node, pid) end)
      assert String.length(detail.state) <= Agent.state_limit()
      assert micros < 1_000_000
    end
  end

  test "the process list names the counter and its detail shows its state", %{node: node} do
    assert {:ok, %{total: total, rows: rows}} = Agent.procs(node, :memory, 100)
    assert total > 50 and length(rows) <= 100
    assert Enum.map(rows, & &1.memory) == Enum.sort(Enum.map(rows, & &1.memory), :desc)

    assert %{pid: pid} = Enum.find(rows, &(&1.name == "ToyMix.Counter"))

    assert {:ok, %{state: "0", mailbox: 0, initial_call: "ToyMix.Counter.init/1"}} =
             Agent.proc_detail(node, pid)
  end

  test "a process outside an OTP loop is not sent a system message", %{node: node} do
    pid = :erpc.call(node, :erlang, :spawn, [:timer, :sleep, [:infinity]])
    text = List.to_string(:erpc.call(node, :erlang, :pid_to_list, [pid]))

    assert {:ok, %{state: nil, state_note: note}} = Agent.proc_detail(node, text)
    assert note =~ "not read"

    assert {:message_queue_len, 0} =
             :erpc.call(node, :erlang, :process_info, [pid, :message_queue_len])

    :erpc.call(node, :erlang, :exit, [pid, :kill])
  end

  test "a process id from elsewhere is refused", %{node: node} do
    assert Agent.proc_detail(node, "not a pid") == {:error, "not a process id"}
    assert Agent.proc_detail(node, "<0.999999.0>") == {:error, "the process has exited"}
  end

  test "a restarted core reattaches to a node listed in .beamarium/nodes.json",
       %{root: root, project: project, node: node} do
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 1
    os_pid = os_pid(root, project)

    [{statem, _}] = Registry.lookup(Beamarium.ProjectNodes, project)
    :ok = DynamicSupervisor.terminate_child(Projects.Supervisor, statem)
    # A fresh core has no distribution yet, and must not need it to read the registry.
    :ok = :net_kernel.stop()

    Projects.open(root, [%{path: project, kind: :mix}], self())
    name = Atom.to_string(node)
    # The node had booted, so it shows as running out of reach until the core reconnects.
    assert %{state: :lost, node: ^name, managed: true} = await_state(project, [:lost, :booting])
    assert %{state: :up, node: ^name} = await_state(project, [:up, :exited])
    assert os_pid(root, project) == os_pid

    {:ok, %{rows: rows}} = Agent.procs(node, :memory, 100)
    %{pid: pid} = Enum.find(rows, &(&1.name == "ToyMix.Counter"))
    assert {:ok, %{state: "1"}} = Agent.proc_detail(node, pid)
    assert {:ok, ^node} = ProjectNode.target(project)
  end
end
