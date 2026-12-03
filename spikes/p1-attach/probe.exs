target = :"target@#{:inet.gethostname() |> elem(1)}"
t = fn label, f ->
  {us, v} = :timer.tc(f)
  IO.puts("#{String.pad_trailing(label, 30)} #{Float.round(us / 1000, 2)} ms")
  v
end

true = t.("connect", fn -> Node.connect(target) end)

defmodule Walk do
  def tree(node, sup) do
    for {id, pid, type, _} <- :erpc.call(node, :supervisor, :which_children, [sup]) do
      {id, pid, type, if(type == :supervisor and is_pid(pid), do: tree(node, pid), else: [])}
    end
  end
  def print(items, d \\ 0), do: for({id, pid, ty, k} <- items, do: (IO.puts("  #{String.duplicate("  ", d)}#{inspect(id)} #{inspect(pid)} #{ty}"); print(k, d + 1)))
end

Walk.print(t.("supervision tree walk", fn -> Walk.tree(target, Target.Sup) end))

agent_src = ~S"""
defmodule ElideAgent do
  def procs do
    for p <- Process.list(), i = Process.info(p, [:registered_name, :memory, :message_queue_len, :current_function]), i != nil, do: {p, i}
  end
  def trace_start(me, mfa) do
    fwd = spawn(fn -> fwd(me, 0) end)
    s = :trace.session_create(:elide, fwd, [])
    :trace.function(s, mfa, true, [:local])
    :trace.process(s, :all, true, [:call])
    :persistent_term.put(:elide_trace, s)
    :ok
  end
  def trace_stop, do: :trace.session_destroy(:persistent_term.get(:elide_trace))
  defp fwd(me, n) do
    receive do
      msg when n < 5 -> send(me, {:traced, msg}); fwd(me, n + 1)
      _ -> fwd(me, n)
    end
  end
end
"""
[{amod, abeam}] = Code.compile_string(agent_src)
IO.puts("  agent beam size: #{byte_size(abeam)} bytes")
t.("inject agent module", fn -> {:module, _} = :erpc.call(target, :code, :load_binary, [amod, ~c"elide_agent", abeam]) end)

procs = t.("all process info", fn -> :erpc.call(target, ElideAgent, :procs, []) end)
IO.puts("  processes on target: #{length(procs)}")
IO.puts("  counter state: #{inspect(t.("sys.get_state", fn -> :erpc.call(target, :sys, :get_state, [Target.Counter]) end))}")
:erpc.call(target, Target.Counter, :bump, [])
IO.puts("  greet before: #{:erpc.call(target, Target.Counter, :greet, [])}")

src = File.read!("target/lib/target/counter.ex") |> String.replace(~s("v1"), ~s("v2"))
[{mod, beam}] = t.("compile on IDE node", fn -> Code.compile_string(src) end)
t.("load_binary on target", fn -> {:module, _} = :erpc.call(target, :code, :load_binary, [mod, ~c"counter.ex", beam]) end)
IO.puts("  greet after: #{:erpc.call(target, Target.Counter, :greet, [])}")
IO.puts("  counter state kept: #{inspect(:erpc.call(target, :sys, :get_state, [Target.Counter]))}")

t.("trace session setup", fn -> :ok = :erpc.call(target, ElideAgent, :trace_start, [self(), {Target.Counter, :handle_call, 3}]) end)
for _ <- 1..3, do: :erpc.call(target, Target.Counter, :bump, [])
for _ <- 1..3 do
  receive do
    {:traced, m} -> IO.puts("  traced: #{inspect(m, limit: 5)}")
  after 1000 -> IO.puts("  no trace message")
  end
end
:erpc.call(target, ElideAgent, :trace_stop, [])

{us, _} = :timer.tc(fn -> for _ <- 1..200, do: :erpc.call(target, :erlang, :node, []) end)
IO.puts("#{String.pad_trailing("erpc round trip (avg of 200)", 30)} #{Float.round(us / 200 / 1000, 3)} ms")
