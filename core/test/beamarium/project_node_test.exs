defmodule Beamarium.ProjectNodeTest do
  # Starts real nodes, which register with epmd and take seconds to boot.
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.NodeRegistry

  @moduletag timeout: 180_000

  setup_all do
    {root, project} = compiled_copy("toy_mix")
    on_exit(fn -> File.rm_rf!(root) end)
    %{root: root, project: project}
  end

  setup %{root: root, project: project} do
    on_exit(fn -> stop(root, project) end)
    assert %{state: :stopped} = open(root, project)
    :ok
  end

  test "a managed node comes up on loopback, and a killed one shows its exit and log",
       %{root: root, project: project} do
    assert %{state: :up, managed: true, otp_release: release, boot_ms: boot_ms, node: node} =
             start_up(project)

    assert release == List.to_string(:erlang.system_info(:otp_release))
    assert is_integer(boot_ms) and boot_ms > 0
    assert node =~ ~r/^beamarium_toy_mix_[a-z0-9]{6}@localhost$/

    os_pid = os_pid(root, project)
    {lsof, 0} = System.cmd("lsof", ["-nP", "-a", "-p", "#{os_pid}", "-iTCP", "-sTCP:LISTEN"])
    listening = lsof |> String.split("\n", trim: true) |> tl()
    assert listening != []
    assert Enum.all?(listening, &(&1 =~ "127.0.0.1:")), lsof

    System.cmd("kill", ["-9", "#{os_pid}"])

    assert %{state: :exited, status: 137, log_tail: tail, node: ^node} =
             await_state(project, [:exited, :lost])

    assert is_list(tail)
    assert NodeRegistry.lookup(root, project) == nil
  end

  test "a dropped connection shows the node lost, then up again", %{root: root, project: project} do
    %{node: node} = start_up(project)
    os_pid = os_pid(root, project)

    :erlang.disconnect_node(String.to_atom(node))

    assert %{state: :lost, node: ^node, since_ms: since} = await_state(project, [:lost, :exited])
    assert_in_delta since, System.os_time(:millisecond), 5_000
    assert %{state: :up, node: ^node} = await_state(project, [:up, :exited])
    assert os_pid(root, project) == os_pid
  end

  test "a node whose application raises on start shows the crash in its log tail, as text",
       %{project: project} do
    app = Path.join(project, "lib/toy_mix/application.ex")
    original = File.read!(app)
    on_exit(fn -> File.write!(app, original) end)

    File.write!(
      app,
      String.replace(
        original,
        "def start(_type, _args) do",
        ~s|def start(_type, _args) do\n    IO.binwrite(:stderr, <<0xFF, 0xFE, "bad bytes\\n">>)\n    raise "boom"|
      )
    )

    Beamarium.ProjectNode.start(project, [])

    assert %{state: :exited, status: status, log_tail: tail} =
             await_state(project, [:exited, :up])

    assert status != 0
    assert Enum.any?(tail, &(&1 =~ "boom")), inspect(tail)
    assert Enum.all?(tail, &String.valid?/1), inspect(tail)
    assert Enum.any?(tail, &(&1 =~ "bad bytes"))
  end

  test "a stopping node counts as stopped only once its OS process is gone",
       %{root: root, project: project} do
    nodes = Path.join([root, ".beamarium", "nodes"])
    stale = Path.join(nodes, "beamarium_toy_mix_old123")
    other = Path.join(nodes, "beamarium_other_old123")
    Enum.each([stale, other], &File.mkdir_p!/1)

    %{node: node} = start_up(project)
    refute File.exists?(stale), "a start removes the folders of the project's ended nodes"
    assert File.exists?(other)
    os_pid = os_pid(root, project)

    Beamarium.ProjectNode.stop(project)
    assert %{state: :stopping, node: ^node} = await_state(project, [:stopping, :stopped])
    assert NodeRegistry.lookup(root, project).os_pid == os_pid
    assert %{state: :stopped} = await_state(project, [:stopped])
    assert {_, status} = System.cmd("kill", ["-0", "#{os_pid}"], stderr_to_stdout: true)
    assert status != 0, "the OS process is gone when the node shows stopped"
    assert NodeRegistry.lookup(root, project) == nil
  end

  test "an agent that keeps failing is tried less often, up to every 5 s" do
    delays = Enum.map(0..12, &Beamarium.ProjectNode.backoff_ms/1)
    assert hd(delays) == 25
    assert delays == Enum.sort(delays)
    assert List.last(delays) == 5_000
  end

  test "each failed attach reports its own reason", %{project: project} do
    Beamarium.ProjectNode.attach(project, "bm_absent_one@localhost", "c")
    assert %{state: :refused, reason: first} = await_state(project, [:refused, :up])
    assert first =~ "bm_absent_one@localhost"

    Beamarium.ProjectNode.attach(project, "bm_absent_two@localhost", "c")
    assert %{state: :refused, reason: second} = await_state(project, [:refused, :up])
    assert second =~ "bm_absent_two@localhost"
  end

  test "a project folder that is gone shows why the node could not start", %{root: root} do
    gone = Path.join(root, "gone")
    Beamarium.Projects.open(root, [%{path: gone, kind: :mix}], self())
    assert %{state: :stopped} = await_state(gone, [:stopped])

    Beamarium.ProjectNode.start(gone, [])
    assert %{state: :exited, log_tail: [message]} = await_state(gone, [:exited, :booting])
    assert message =~ "could not start the node"
    stop(root, gone)
  end
end
