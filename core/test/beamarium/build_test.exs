defmodule Beamarium.BuildTest do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.ProjectNode
  alias Beamarium.Protocol.{Build, Reload}

  @moduletag timeout: 300_000

  setup do
    {root, project} = compiled_copy("toy_mix")

    on_exit(fn ->
      stop(root, project)
      File.rm_rf!(root)
    end)

    open(root, project)
    counter = Path.join(project, "lib/toy_mix/counter.ex")
    %{root: root, project: project, counter: counter, source: File.read!(counter)}
  end

  test "a syntax error is reported on its line, the node keeps its code and state, and a fix reloads",
       %{project: project, counter: counter, source: source} do
    %{node: node} = start_up(project)
    node = String.to_atom(node)
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 1

    File.write!(
      counter,
      String.replace(source, ~s(def greet, do: "v1"), ~s(def greet, do: "v2"(\n))
    )

    Beamarium.Build.saved(project, counter, 2)
    %{build: %{state: :failed, diagnostics: diagnostics}} = await_built(project, 2)

    assert %{line: 7, severity: :error} = Enum.find(diagnostics, &(&1.file == counter))
    refute_receive {:build, %Reload{}}, 500
    assert :erpc.call(node, ToyMix.Counter, :greet, []) == "v1"
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 2

    File.write!(counter, String.replace(source, ~s("v1"), ~s("v2")))
    Beamarium.Build.saved(project, counter, 3)
    %{build: %{state: :ok}} = await_built(project, 3)

    assert_receive {:build, %Reload{saved: %{version: 3}, error: nil, modules: modules}}, 30_000
    assert %{result: :loaded, module: "ToyMix.Counter"} in modules
    assert :erpc.call(node, ToyMix.Counter, :greet, []) == "v2"
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 3
  end

  test "a same-size save within the second of the last one still reloads",
       %{project: project, counter: counter, source: source} do
    %{node: node} = start_up(project)
    node = String.to_atom(node)
    second = System.os_time(:second) - 30

    for {version, text} <- [{2, "v2"}, {3, "v3"}] do
      File.write!(counter, String.replace(source, "v1", text))
      File.touch!(counter, second)
      Beamarium.Build.saved(project, counter, version)
      %{build: %{state: :ok}} = await_built(project, version)
      assert_receive {:build, %Reload{saved: %{version: ^version}}}, 30_000
      assert :erpc.call(node, ToyMix.Counter, :greet, []) == text
    end
  end

  test "five saves within 100 ms cause at most two builds",
       %{project: project, counter: counter, source: source} do
    for version <- 1..5 do
      File.write!(counter, String.replace(source, ~s("v1"), ~s("v1.#{version}")))
      Beamarium.Build.saved(project, counter, version)
      Process.sleep(20)
    end

    %{build: %{state: :ok}} = await_built(project, 5)
    Process.sleep(1_000)

    builds = count_running(0)
    assert builds in 1..2, "#{builds} builds"
  end

  test "Start with a broken build does not start a node and says the build failed",
       %{project: project, counter: counter, source: source} do
    File.write!(counter, String.replace(source, "def greet", "def greet("))
    ProjectNode.start(project, [])

    assert %{state: :build_failed, diagnostics: [_ | _]} =
             await_state(project, [:build_failed, :booting])

    refute_receive {:node_state, ^project, %{state: :booting}}, 500

    File.write!(counter, source)
    start_up(project)
  end

  test "a process blocked in old code is named, and killed only when asked",
       %{project: project} do
    %{node: node} = start_up(project)
    target = String.to_atom(node)
    waiter_file = Path.join(project, "lib/toy_mix/waiter.ex")
    waiter = :erpc.call(target, Process, :whereis, [ToyMix.Waiter])
    pid = List.to_string(:erpc.call(target, :erlang, :pid_to_list, [waiter]))

    source = File.read!(waiter_file)

    File.write!(
      waiter_file,
      String.replace(source, "  defp wait do", "  def v2, do: 2\n\n  defp wait do")
    )

    Beamarium.Build.saved(project, waiter_file, 2)
    %{build: %{state: :ok}} = await_built(project, 2)

    assert_receive {:build, %Reload{modules: modules}}, 30_000

    assert %{result: :blocked, module: "ToyMix.Waiter", loaded: true, procs: [%{pid: ^pid}]} =
             Enum.find(modules, &(&1.module == "ToyMix.Waiter"))

    Process.sleep(500)
    assert :erpc.call(target, Process, :alive?, [waiter])

    Beamarium.Build.kill_old_code(project, node, "ToyMix.Waiter", [pid])
    assert_receive {:build, %Reload{modules: after_kill}}, 30_000
    refute Enum.any?(after_kill, &(&1.result == :blocked))
    refute :erpc.call(target, Process, :alive?, [waiter])
  end

  test "rebar3 output in either format becomes diagnostics on the right lines" do
    rich = """
    ===> Compiling src/toy_rebar3_counter.erl failed
        \\x{250C}\\x{2500} src/toy_rebar3_counter.erl:
        \\x{2502}
     16 \\x{2502}  handle_call(increment, _From, Count) ->
        \\x{2502}  \\x{2570}\\x{2500}\\x{2500} syntax error before: handle_call

        ┌─ src/toy_rebar3_counter.erl:
        │
     19 │  handle_cast(Unused, Count) ->
        │              ╰── Warning: variable 'Unused' is unused
    src/other.erl:3:7: head mismatch
    """

    assert [
             %{file: "/p/src/toy_rebar3_counter.erl", line: 16, column: 1, severity: :error},
             %{line: 19, column: 13, severity: :warning, message: "variable 'Unused' is unused"},
             %{file: "/p/src/other.erl", line: 3, column: 7, message: "head mismatch"}
           ] = Beamarium.Build.rebar3_diagnostics(rich, "/p")
  end

  test "a rebar3 project's ebins cover the top-level app and each app under apps/" do
    root = Path.join(System.tmp_dir!(), "bm-rebar3-#{System.unique_integer([:positive])}")
    on_exit(fn -> File.rm_rf!(root) end)

    for src <- ["src/top.app.src", "apps/one/src/one.app.src"] do
      File.mkdir_p!(Path.dirname(Path.join(root, src)))
      File.write!(Path.join(root, src), "")
    end

    assert Enum.sort(Beamarium.Build.rebar3_ebins(root)) ==
             Enum.sort(
               for app <- ["top", "one"], do: Path.join(root, "_build/default/lib/#{app}/ebin")
             )
  end

  defp await_built(project, version) do
    receive do
      {:build, %Build{project: ^project, saved: %{version: ^version}, build: %{state: state}} = b}
      when state != :running ->
        b
    after
      60_000 -> flunk("no finished build of version #{version}")
    end
  end

  defp count_running(n) do
    receive do
      {:build, %Build{build: %{state: :running}}} -> count_running(n + 1)
    after
      0 -> n
    end
  end
end
