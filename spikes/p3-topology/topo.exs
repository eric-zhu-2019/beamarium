target = :"target@#{:inet.gethostname() |> elem(1)}"
Process.sleep(4000)
true = Node.connect(target)
t = fn label, f -> {us, v} = :timer.tc(f); IO.puts("#{String.pad_trailing(label, 42)} #{Float.round(us / 1000, 2)} ms"); v end

src = ~C"""
-module(elide_topo).
-export([cluster/0, tree/2, ego/1]).
stats() -> #{node => node(), otp => list_to_binary(erlang:system_info(otp_release)),
             procs => erlang:system_info(process_count), mem => erlang:memory(total)}.
cluster() -> #{self => stats(), peers => [rs(N) || N <- nodes(connected)]}.
rs(N) -> try erpc:call(N, erlang, system_info, [process_count], 1000) of
           C -> #{node => N, procs => C} catch _:_ -> #{node => N, procs => -1} end.
tree(Sup, Max) ->
  Kids = supervisor:which_children(Sup),
  N = length(Kids),
  Shown = lists:sublist(Kids, Max),
  #{pid => pid_to_list(whereis_or(Sup)), count => N,
    children => [child(C, Max) || C <- Shown],
    hidden => N - length(Shown)}.
whereis_or(P) when is_pid(P) -> P;
whereis_or(A) -> whereis(A).
child({Id, P, supervisor, _}, Max) when is_pid(P) ->
  maps:merge(#{id => fmt(Id), type => supervisor}, tree(P, Max));
child({Id, P, T, _}, _) -> #{id => fmt(Id), type => T, pid => fmt(P)}.
ego(P) ->
  {links, L} = process_info(P, links), {monitors, M} = process_info(P, monitors),
  {monitored_by, B} = process_info(P, monitored_by),
  #{links => [fmt(X) || X <- L], monitors => [fmt(X) || X <- M], monitored_by => [fmt(X) || X <- B]}.
fmt(X) -> iolist_to_binary(io_lib:format("~0p", [X])).
"""
{:ok, toks, _} = :erpc.call(target, :erl_scan, :string, [src])
forms = toks |> Enum.chunk_while([], fn {:dot, _} = d, a -> {:cont, Enum.reverse([d | a]), []}; x, a -> {:cont, [x | a]} end, fn a -> {:cont, a} end)
  |> Enum.reject(&(&1 == [])) |> Enum.map(&(:erpc.call(target, :erl_parse, :parse_form, [&1]) |> elem(1)))
{:ok, m, bin} = :erpc.call(target, :compile, :forms, [forms, [:binary, :return_errors]])
{:module, _} = :erpc.call(target, :code, :load_binary, [m, ~c"elide_topo.erl", bin])

c = t.("cluster snapshot", fn -> :erpc.call(target, :elide_topo, :cluster, []) end)
IO.puts("  self: #{inspect(Map.take(c.self, [:node, :otp, :procs]))}")
IO.puts("  peers: #{inspect(c.peers)}")

json = fn v -> v |> :erlang.term_to_binary() |> byte_size() end
full = t.("tree, all 10k children", fn -> :erpc.call(target, :elide_topo, :tree, [Target.Sup, 1_000_000]) end)
IO.puts("  ETF bytes, full tree: #{json.(full)}")
grouped = t.("tree, first 50 per supervisor", fn -> :erpc.call(target, :elide_topo, :tree, [Target.Sup, 50]) end)
IO.puts("  ETF bytes, grouped tree: #{json.(grouped)}")
dyn = Enum.find(grouped.children, &(&1.id =~ "Dyn"))
IO.puts("  dynamic supervisor: count=#{dyn.count} shown=#{length(dyn.children)} hidden=#{dyn.hidden}")
counter = :erpc.call(target, Process, :whereis, [Target.Counter])
e = t.("ego graph of Target.Counter", fn -> :erpc.call(target, :elide_topo, :ego, [counter]) end)
IO.puts("  #{inspect(e)}")
{us, _} = :timer.tc(fn -> for _ <- 1..20, do: :erpc.call(target, :elide_topo, :tree, [Target.Sup, 50]) end)
IO.puts("grouped tree refresh, avg of 20              #{Float.round(us / 20 / 1000, 2)} ms")
