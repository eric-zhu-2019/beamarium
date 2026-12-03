target = String.to_atom(System.get_env("TARGET", "target@#{:inet.gethostname() |> elem(1)}"))
page = String.to_integer(System.get_env("PAGE", "50"))
interval = String.to_integer(System.get_env("INTERVAL_MS", "1000"))
root = String.to_atom(System.get_env("ROOT", "Elixir.Target.Sup"))
{:ok, _} = Node.start(:"elide_feed_#{System.unique_integer([:positive])}", name_domain: :shortnames, hidden: true)
Node.set_cookie(String.to_atom(System.get_env("COOKIE", "elide")))
Stream.repeatedly(fn -> Node.connect(target) end) |> Enum.find(fn ok -> ok || (Process.sleep(500); false) end)

src = ~C"""
-module(elide_feed_agent).
-export([tree/2]).
tree(Sup, Page) ->
  Kids = supervisor:which_children(Sup),
  Strategy = try element(1, element(2, sys:get_state(Sup, 1000))) of S -> S catch _:_ -> unknown end,
  Shown = lists:sublist(Kids, Page),
  #{count => length(Kids), hidden => length(Kids) - length(Shown), strategy => Strategy,
    children => [child(C, Page) || C <- Shown]}.
child({Id, P, supervisor, _}, Page) when is_pid(P) ->
  maps:merge(#{id => fmt(Id), kind => supervisor, pid => fmt(P), mailbox => mq(P)}, tree(P, Page));
child({Id, P, T, _}, _) -> #{id => fmt(Id), kind => T, pid => fmt(P), mailbox => mq(P)}.
mq(P) when is_pid(P) -> case process_info(P, message_queue_len) of {_, N} -> N; _ -> 0 end;
mq(_) -> 0.
fmt(X) -> iolist_to_binary(io_lib:format("~0p", [X])).
"""
{:ok, toks, _} = :erpc.call(target, :erl_scan, :string, [src])
forms = toks
  |> Enum.chunk_while([], fn {:dot, _} = d, a -> {:cont, Enum.reverse([d | a]), []}; x, a -> {:cont, [x | a]} end, fn a -> {:cont, a} end)
  |> Enum.reject(&(&1 == []))
  |> Enum.map(&(:erpc.call(target, :erl_parse, :parse_form, [&1]) |> elem(1)))
{:ok, m, bin} = :erpc.call(target, :compile, :forms, [forms, [:binary]])
{:module, _} = :erpc.call(target, :code, :load_binary, [m, ~c"elide_feed_agent.erl", bin])

root_pid = :erpc.call(target, :erlang, :whereis, [root])
Stream.iterate(1, &(&1 + 1))
|> Enum.each(fn seq ->
  {us, tree} = :timer.tc(fn -> :erpc.call(target, :elide_feed_agent, :tree, [root, page]) end)
  snap = %{seq: seq, node: target, sample_us: us,
           root: Map.merge(tree, %{id: inspect(root), kind: :supervisor, pid: List.to_string(:erpc.call(target, :erlang, :pid_to_list, [root_pid])), mailbox: 0})}
  IO.puts(JSON.encode!(snap))
  Process.sleep(interval)
end)
