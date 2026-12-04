defmodule Beamarium.ProjectNode do
  @moduledoc """
  Owns one project's node: a managed node this core starts under the project's toolchain, or
  an external node attached by name and cookie.

      :stopped → :booting → :up → :lost → :up
                         ↘ :exited    ↘ :exited
      :booting | :up | :lost → (stop) → :stopping → :stopped
      :stopped → (attach) → :up | :refused

  A managed node runs detached from the core under a small `sh` wrapper that writes the
  node's exit status to a file, so the node outlives a core restart and the next core finds
  it again through `Beamarium.NodeRegistry`. The node writes a ready file once its
  applications have started; the core counts the node up only then.

  Every state change goes to `notify` as `{:node_state, project, state}`, where `state` is the
  `Beamarium.Protocol` node state map.
  """
  @behaviour :gen_statem

  require Logger

  alias Beamarium.{Agent, NodeRegistry, Toolchain}

  @boot_poll 25
  @connect_every 8
  @alive_every 40
  @lost_poll 500
  @stop_grace 5_000
  @tail_lines 40
  @tail_bytes 16_384
  @line_chars 300

  defstruct [
    :root,
    :project,
    :kind,
    :notify,
    :env,
    :pending_start,
    :target,
    :info,
    :since_ms,
    :exit,
    :reason,
    polls: 0,
    agent_failures: 0
  ]

  # A node this core talks to. `dir` holds a managed node's log, pid, status, and ready
  # files; an attached node has none.
  defmodule Target do
    @moduledoc false
    defstruct [:node, :cookie, :managed, :dir, :os_pid, :spawned_at, connected: false]
  end

  ## API

  def child_spec(opts) do
    %{id: {__MODULE__, opts[:project]}, start: {__MODULE__, :start_link, [opts]}}
  end

  @doc """
  Options: `:root` the workspace, `:project` its path, `:kind` `:mix`, `:umbrella`, or
  `:rebar3`, and `:notify` the pid that gets state changes.
  """
  def start_link(opts),
    do: :gen_statem.start_link(via(opts[:project]), __MODULE__, opts, [])

  def via(project), do: {:via, Registry, {Beamarium.ProjectNodes, project}}

  def start(project, flags), do: :gen_statem.cast(via(project), {:start, flags})
  def attach(project, name, cookie), do: :gen_statem.cast(via(project), {:attach, name, cookie})
  def stop(project), do: :gen_statem.cast(via(project), :stop)

  @doc "Sends the current state to `notify` again, and sends later ones there too."
  def announce(project, notify), do: :gen_statem.cast(via(project), {:announce, notify})

  @doc "The node to query for `project`, while it is up."
  @spec target(Path.t()) :: {:ok, node()} | :error
  def target(project) do
    :gen_statem.call(via(project), :target, 2_000)
  catch
    :exit, _ -> :error
  end

  @doc """
  Makes this core a hidden node that listens for no connections, so it needs no epmd entry
  and no open port, and never shows in the project's `Node.list/0`.
  """
  def ensure_distributed do
    if Node.alive?() do
      :ok
    else
      name = :"beamarium_core_#{random(8)}@localhost"
      opts = %{name_domain: :shortnames, dist_listen: false, hidden: true}

      case :net_kernel.start(name, opts) do
        {:ok, _} -> :ok
        {:error, {:already_started, _}} -> :ok
        error -> error
      end
    end
  end

  ## gen_statem

  @impl true
  def callback_mode, do: [:handle_event_function, :state_enter]

  @impl true
  def init(opts) do
    data = %__MODULE__{
      root: Keyword.fetch!(opts, :root),
      project: Keyword.fetch!(opts, :project),
      kind: Keyword.fetch!(opts, :kind),
      notify: Keyword.fetch!(opts, :notify)
    }

    resolve_toolchain(data.project)

    case NodeRegistry.lookup(data.root, data.project) do
      nil ->
        {:ok, :stopped, data}

      entry ->
        {:ok, :booting, %{data | target: struct(Target, Map.put(entry, :managed, true))}}
    end
  end

  @impl true
  def handle_event(:enter, _old, state, data) do
    if state == :exited and data.target.managed,
      do: NodeRegistry.delete(data.root, data.project)

    send(data.notify, {:node_state, data.project, shown(state, data)})

    case state do
      :booting ->
        {:keep_state, %{data | polls: 0, agent_failures: 0}, [{:state_timeout, 0, :poll}]}

      :lost ->
        {:keep_state_and_data, [{:state_timeout, @lost_poll, :poll}]}

      _ ->
        :keep_state_and_data
    end
  end

  def handle_event({:call, from}, :target, state, data) do
    reply = if state == :up, do: {:ok, node_atom(data.target)}, else: :error
    {:keep_state_and_data, [{:reply, from, reply}]}
  end

  def handle_event(:cast, {:announce, notify}, state, data) do
    send(notify, {:node_state, data.project, shown(state, data)})
    {:keep_state, %{data | notify: notify}}
  end

  def handle_event(:info, {:toolchain, env}, state, data) do
    data = %{data | env: env}

    case data.pending_start do
      flags when is_list(flags) and state in [:stopped, :exited, :refused] ->
        again(state, launch(%{data | pending_start: nil}, flags))

      _ ->
        {:keep_state, %{data | pending_start: nil}}
    end
  end

  def handle_event(:cast, {:start, flags}, state, data)
      when state in [:stopped, :exited, :refused] do
    if data.env,
      do: again(state, launch(data, flags)),
      else: {:keep_state, %{data | pending_start: flags}}
  end

  def handle_event(:cast, {:attach, name, cookie}, state, data)
      when state in [:stopped, :exited, :refused] do
    again(state, attach_node(%{data | pending_start: nil}, name, cookie))
  end

  # A managed node counts as stopped only once its OS process is gone, so a Start cannot
  # race the old node, and a core that dies meanwhile leaves the registry entry for the next
  # core to find.
  def handle_event(:cast, :stop, state, %{target: %Target{managed: true}} = data)
      when state in [:booting, :up, :lost] do
    stop_target(data.target, self())
    {:next_state, :stopping, %{data | info: nil, pending_start: nil}}
  end

  def handle_event(:cast, :stop, state, data) when state in [:booting, :up, :lost] do
    :erlang.disconnect_node(node_atom(data.target))
    {:next_state, :stopped, %{data | target: nil, info: nil, pending_start: nil}}
  end

  def handle_event(:info, {:stopped, node}, :stopping, %{target: %Target{node: node}} = data) do
    NodeRegistry.delete(data.root, data.project)
    {:next_state, :stopped, %{data | target: nil}}
  end

  def handle_event(:cast, :stop, _state, data),
    do: {:keep_state, %{data | pending_start: nil}}

  def handle_event(:cast, _ignored, _state, _data), do: :keep_state_and_data

  def handle_event(:state_timeout, :poll, :booting, data), do: poll_booting(data)
  def handle_event(:state_timeout, :poll, :lost, data), do: poll_lost(data)

  def handle_event(:info, {:nodedown, node}, state, %{target: %Target{} = target} = data)
      when state in [:booting, :up] do
    if node == node_atom(target) do
      data = %{data | target: %{target | connected: false}}

      cond do
        state == :booting -> {:keep_state, data}
        alive?(target) -> {:next_state, :lost, %{data | since_ms: now_ms()}}
        true -> exited(data)
      end
    else
      :keep_state_and_data
    end
  end

  def handle_event(:info, _stale, _state, _data), do: :keep_state_and_data

  # A second refusal or a failed restart lands in the state it left, which would skip the
  # enter that reports it.
  defp again(state, {:next_state, state, data}), do: {:repeat_state, data}
  defp again(_state, result), do: result

  ## Starting a managed node

  defp launch(data, flags) do
    sweep(data)

    with :ok <- ensure_distributed(),
         {:ok, target} <- spawn_node(data, flags) do
      remember(data, target)
      {:next_state, :booting, %{data | target: target, info: nil, exit: nil}}
    else
      {:error, reason} ->
        Logger.error("cannot start the node for #{data.project}: #{inspect(reason)}")
        message = "Beamarium could not start the node: #{inspect(reason)}"
        exited(%{data | target: %Target{node: "", managed: true}}, {nil, [message]})
    end
  end

  # Removes the folders of this project's earlier nodes. None is in the registry any more, so
  # each belongs to a node that has ended.
  defp sweep(data) do
    pattern = Path.join([data.root, ".beamarium", "nodes", "beamarium_#{slug(data.project)}_*"])
    Enum.each(Path.wildcard(pattern), &File.rm_rf/1)
  end

  defp remember(data, target) do
    entry = Map.take(Map.from_struct(target), [:node, :cookie, :os_pid, :dir, :spawned_at])
    NodeRegistry.put(data.root, data.project, entry)
  end

  defp spawn_node(data, flags) do
    name = "beamarium_#{slug(data.project)}_#{random(6)}@localhost"
    cookie = random(20)
    dir = Path.join([NodeRegistry.dir(data.root), "nodes", hd(String.split(name, "@"))])
    File.mkdir_p!(dir)
    files = Map.new([:log, :pid, :status, :ready], &{&1, Path.join(dir, Atom.to_string(&1))})

    env =
      Map.merge(data.env, %{
        "MIX_ENV" => "dev",
        "ERL_EPMD_ADDRESS" => "127.0.0.1",
        "BM_LOG" => files.log,
        "BM_PID" => files.pid,
        "BM_STATUS" => files.status,
        "BM_READY" => files.ready
      })

    port_env =
      Enum.map(env, fn {k, v} -> {String.to_charlist(k), String.to_charlist(v)} end) ++
        Enum.map(~w(BEAMARIUM_SOCKET ERL_CRASH_DUMP_SECONDS), &{String.to_charlist(&1), false})

    argv = command(data.kind, data.project, name, cookie, flags)
    spawned_at = now_ms()

    opts = [:exit_status, args: ["-c", wrapper(), "sh" | argv], cd: data.project, env: port_env]

    case open_port(opts) do
      {:ok, port} -> await_wrapper(port, name, cookie, dir, spawned_at)
      error -> error
    end
  end

  # A project folder that is gone makes the spawn raise.
  defp open_port(opts) do
    {:ok, Port.open({:spawn_executable, "/bin/sh"}, opts)}
  rescue
    e in ErlangError -> {:error, {:spawn, e.original}}
  end

  defp await_wrapper(port, name, cookie, dir, spawned_at) do
    receive do
      {^port, {:exit_status, 0}} ->
        target = %Target{dir: dir}

        {:ok,
         %Target{
           node: name,
           cookie: cookie,
           managed: true,
           dir: dir,
           os_pid: await_pid(target, 500),
           spawned_at: spawned_at
         }}

      {^port, {:exit_status, status}} ->
        {:error, {:wrapper_exit, status}}
    after
      5_000 ->
        Port.close(port)
        {:error, :wrapper_timeout}
    end
  end

  # Runs the node in the background with no terminal, writes its pid, and after it ends,
  # its exit status. The outer shell returns at once, so the node is no child of the core.
  defp wrapper do
    ~S"""
    exec </dev/null >/dev/null 2>&1
    (
      "$@" >"$BM_LOG" 2>&1 </dev/null &
      echo $! >"$BM_PID.tmp" && mv "$BM_PID.tmp" "$BM_PID"
      wait $!
      echo $? >"$BM_STATUS.tmp" && mv "$BM_STATUS.tmp" "$BM_STATUS"
    ) &
    """
  end

  @dist_flags ["-kernel", "inet_dist_use_interface", "{127,0,0,1}"]
  @mix_ready ~S|File.write!(System.fetch_env!("BM_READY"), Integer.to_string(System.os_time(:millisecond)))|

  defp command(kind, _project, name, cookie, flags) when kind in [:mix, :umbrella] do
    erl = Enum.join(@dist_flags ++ flags, " ")

    ~w(elixir --sname #{name} --cookie #{cookie}) ++
      ["--erl", erl, "-S", "mix", "run", "--no-halt", "-e", @mix_ready]
  end

  defp command(:rebar3, project, name, cookie, flags) do
    config =
      if File.exists?(Path.join(project, "config/sys.config")),
        do: ~w(-config config/sys),
        else: []

    start =
      "lists:foreach(fun(A) -> case application:ensure_all_started(A) of {ok, _} -> ok; " <>
        "E -> io:format(standard_error, \"Beamarium could not start ~p: ~p~n\", [A, E]), " <>
        "halt(1) end end, [#{Enum.map_join(rebar3_apps(project), ",", &"'#{&1}'")}]), " <>
        "file:write_file(os:getenv(\"BM_READY\"), integer_to_list(os:system_time(millisecond)))."

    script = ~S|rebar3 compile && exec erl "$@" -pa _build/default/lib/*/ebin|

    ["/bin/sh", "-c", script, "sh", "-sname", name, "-setcookie", cookie, "-noinput"] ++
      @dist_flags ++ config ++ flags ++ ["-eval", start]
  end

  # The apps `rebar3 shell` would start: the shell config's, else every app in the project.
  defp rebar3_apps(project) do
    configured =
      case :file.consult(Path.join(project, "rebar.config")) do
        {:ok, terms} -> get_in(terms, [:shell, :apps])
        _ -> nil
      end

    configured ||
      for file <- Path.wildcard(Path.join(project, "{src,apps/*/src}/*.app.src")),
          do: file |> Path.basename(".app.src") |> String.to_atom()
  end

  ## Attaching to an external node

  defp attach_node(data, name, cookie) do
    name = if String.contains?(name, "@"), do: name, else: "#{name}@#{short_host()}"
    node = String.to_atom(name)
    target = %Target{node: name, cookie: cookie, managed: false}

    with :ok <- ensure_distributed(),
         true <- :erlang.set_cookie(node, String.to_atom(cookie)),
         true <- Node.connect(node),
         {:ok, data} <- connected(%{data | target: target, exit: nil}) do
      {:next_state, :up, data}
    else
      _ ->
        reason =
          if registered?(name),
            do: "Connection refused. Check the cookie.",
            else: "No node named #{name} is running on this computer."

        {:next_state, :refused, %{data | target: target, reason: reason}}
    end
  end

  defp short_host do
    {:ok, host} = :inet.gethostname()
    List.to_string(host)
  end

  defp registered?(name) do
    [short, host] = String.split(name, "@", parts: 2)

    match?(
      {:port, _, _},
      :erl_epmd.port_please(String.to_charlist(short), String.to_charlist(host))
    )
  end

  ## Polling

  defp poll_booting(%{target: target} = data) do
    data = %{data | polls: data.polls + 1}
    target = if target.os_pid, do: target, else: %{target | os_pid: read_pid(file(target, :pid))}
    data = %{data | target: target}

    cond do
      File.exists?(file(target, :status)) ->
        exited(data)

      not target.connected and (ready?(target) or rem(data.polls, @connect_every) == 1) ->
        case connect(data) do
          {:ok, data} -> poll_booting_connected(data)
          :error -> check_alive_then_poll(data)
        end

      target.connected ->
        poll_booting_connected(data)

      true ->
        check_alive_then_poll(data)
    end
  end

  defp poll_booting_connected(data) do
    if ready?(data.target) do
      case up(data) do
        {:ok, data} -> {:next_state, :up, data}
        {:error, data} -> {:keep_state, data, [{:state_timeout, backoff(data), :poll}]}
      end
    else
      {:keep_state, data, [{:state_timeout, @boot_poll, :poll}]}
    end
  end

  defp check_alive_then_poll(data) do
    if rem(data.polls, @alive_every) == 0 and not alive?(data.target),
      do: exited(data),
      else: {:keep_state, data, [{:state_timeout, @boot_poll, :poll}]}
  end

  defp poll_lost(data) do
    with {:ok, data} <- connect(data),
         {:ok, data} <- up(data) do
      {:next_state, :up, data}
    else
      failed ->
        data =
          case failed do
            {:error, data} -> data
            :error -> data
          end

        if alive?(data.target),
          do: {:keep_state, data, [{:state_timeout, max(@lost_poll, backoff(data)), :poll}]},
          else: exited(data)
    end
  end

  defp connect(%{target: target} = data) do
    with :ok <- ensure_distributed(),
         true <- :erlang.set_cookie(node_atom(target), String.to_atom(target.cookie)),
         true <- Node.connect(node_atom(target)) do
      :erlang.monitor_node(node_atom(target), true)
      {:ok, %{data | target: %{target | connected: true}}}
    else
      _ -> :error
    end
  end

  # For an attached node, which is up as soon as it is connected.
  defp connected(%{target: target} = data) do
    :erlang.monitor_node(node_atom(target), true)
    up(%{data | target: %{target | connected: true}})
  end

  defp up(%{target: target} = data) do
    node = node_atom(target)

    with {:ok, _} <- Agent.inject(node),
         {:ok, info} <- Agent.info(node) do
      target = %{target | os_pid: info.os_pid}
      if target.managed, do: remember(data, target)

      info = Map.put(info, :boot_ms, boot_ms(target))
      {:ok, %{data | target: target, info: info, agent_failures: 0}}
    else
      error ->
        if data.agent_failures == 0,
          do:
            Logger.warning(
              "node #{target.node} is connected but the agent failed: #{inspect(error)}"
            )

        {:error, %{data | agent_failures: data.agent_failures + 1}}
    end
  end

  # An agent that keeps failing is tried less and less often, up to every 5 s, so the user's
  # node is not asked to compile it 40 times a second.
  defp backoff(%{agent_failures: n}), do: backoff_ms(n)

  @doc false
  def backoff_ms(failures), do: min(@boot_poll * Integer.pow(2, min(failures, 10)), 5_000)

  defp boot_ms(%Target{managed: true, spawned_at: spawned} = target) when is_integer(spawned) do
    case Integer.parse(read(file(target, :ready))) do
      {ready, ""} when ready >= spawned -> ready - spawned
      _ -> nil
    end
  end

  defp boot_ms(_), do: nil

  ## Exit, stop, and cleanup

  defp exited(%{target: target} = data, exit \\ nil) do
    exit = exit || {exit_status(target), log_tail(target)}
    {:next_state, :exited, %{data | exit: exit, info: nil}}
  end

  # The wrapper writes the status a moment after the node's connection drops.
  defp exit_status(%Target{dir: nil}), do: nil
  defp exit_status(target), do: await_status(target, 0)

  defp await_status(target, waited) do
    case Integer.parse(String.trim(read(file(target, :status)))) do
      {status, ""} ->
        status

      _ when waited < 1_000 ->
        Process.sleep(50)
        await_status(target, waited + 50)

      _ ->
        nil
    end
  end

  defp log_tail(%Target{dir: nil}), do: []

  defp log_tail(target) do
    path = file(target, :log)

    case File.open(path, [:read, :binary]) do
      {:ok, io} ->
        size = File.stat!(path).size

        bytes =
          case :file.pread(io, max(size - @tail_bytes, 0), @tail_bytes) do
            {:ok, bytes} -> bytes
            _ -> ""
          end

        File.close(io)

        bytes
        |> String.split(~r/\r?\n/)
        |> then(&if size > @tail_bytes, do: tl(&1), else: &1)
        |> Enum.map(&(&1 |> String.replace_invalid() |> String.slice(0, @line_chars)))
        |> Enum.drop_while(&(&1 == ""))
        |> Enum.reverse()
        |> Enum.drop_while(&(&1 == ""))
        |> Enum.take(@tail_lines)
        |> Enum.reverse()

      {:error, _} ->
        []
    end
  end

  # Asks a managed node to stop, kills it after a grace period, and tells `owner` once it is
  # gone. Runs apart from the state machine, which shows the node stopping meanwhile, and
  # reports even if a step fails, so the node never stays stopping.
  defp stop_target(%Target{} = target, owner) do
    node = node_atom(target)
    :erlang.monitor_node(node, false)

    spawn(fn ->
      try do
        target = %{target | os_pid: target.os_pid || await_pid(target, 2_000)}
        if target.connected, do: :erpc.cast(node, :init, :stop, []), else: signal(target, "TERM")
        await_exit(target, @stop_grace)
        if alive?(target), do: signal(target, "KILL")
        await_exit(target, 1_000)
        :erlang.disconnect_node(node)
        remove_dir(target)
      after
        send(owner, {:stopped, target.node})
      end
    end)
  end

  # The wrapper writes the pid a moment after it starts the node.
  defp await_pid(target, left) do
    case read_pid(file(target, :pid)) do
      nil when left > 0 ->
        Process.sleep(50)
        await_pid(target, left - 50)

      pid ->
        pid
    end
  end

  defp await_exit(target, left) when left > 0 do
    if alive?(target) do
      Process.sleep(100)
      await_exit(target, left - 100)
    end
  end

  defp await_exit(_target, _left), do: :ok

  defp signal(target, signal) do
    if alive?(target),
      do: System.cmd("kill", ["-#{signal}", "#{target.os_pid}"], stderr_to_stdout: true)
  end

  # A managed node's pid counts only while it still runs this node, so a recycled pid is
  # never signalled. An attached node may run anywhere, so it counts while epmd lists it.
  defp alive?(%Target{managed: false, node: node}), do: registered?(node)

  defp alive?(%Target{os_pid: pid, node: node}) when is_integer(pid) do
    case System.cmd("ps", ["-o", "command=", "-p", "#{pid}"], stderr_to_stdout: true) do
      {out, 0} -> String.contains?(out, hd(String.split(node, "@")))
      _ -> false
    end
  end

  defp alive?(%Target{}), do: true

  defp remove_dir(%Target{dir: dir}) when is_binary(dir), do: File.rm_rf(dir)
  defp remove_dir(_), do: :ok

  ## Helpers

  defp shown(:stopped, _), do: %{state: :stopped}
  defp shown(:stopping, %{target: t}), do: %{state: :stopping, node: t.node}
  defp shown(:booting, %{target: t}), do: %{state: :booting, node: t.node, managed: t.managed}

  defp shown(:up, %{target: t, info: info}) do
    %{
      state: :up,
      node: t.node,
      managed: t.managed,
      otp_release: info.otp_release,
      boot_ms: info.boot_ms
    }
  end

  defp shown(:lost, %{target: t, since_ms: since}),
    do: %{state: :lost, node: t.node, managed: t.managed, since_ms: since}

  defp shown(:exited, %{target: t, exit: {status, tail}}),
    do: %{state: :exited, node: t.node, status: status, log_tail: tail}

  defp shown(:refused, %{target: t, reason: reason}),
    do: %{state: :refused, node: t.node, reason: reason}

  defp ready?(target), do: File.exists?(file(target, :ready))
  defp file(%Target{dir: dir}, name), do: Path.join(dir, Atom.to_string(name))
  defp node_atom(%Target{node: node}), do: String.to_atom(node)

  defp read(path) do
    case File.read(path) do
      {:ok, text} -> text
      _ -> ""
    end
  end

  defp read_pid(path) do
    case Integer.parse(String.trim(read(path))) do
      {pid, ""} when pid > 0 -> pid
      _ -> nil
    end
  end

  # Unlinked, so a state machine that ends mid-probe does not cut the probe's `erl` off its
  # output, which makes that `erl` write a crash dump into the core's folder.
  defp resolve_toolchain(project) do
    parent = self()
    spawn(fn -> send(parent, {:toolchain, Toolchain.resolve(project).env}) end)
  end

  defp slug(project) do
    project |> Path.basename() |> String.downcase() |> String.replace(~r/[^a-z0-9_]/, "_")
  end

  defp random(n) do
    alphabet = ~c"abcdefghijklmnopqrstuvwxyz0123456789"

    for <<byte <- :crypto.strong_rand_bytes(n)>>,
      into: "",
      do: <<Enum.at(alphabet, rem(byte, 36))>>
  end

  defp now_ms, do: System.os_time(:millisecond)
end
