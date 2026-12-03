target = :"target@#{:inet.gethostname() |> elem(1)}"
true = Node.connect(target)
src = ~c"""
-module(elide_agent_erl).
-export([ping/0, tree/1]).
ping() -> {pong, erlang:system_info(otp_release)}.
tree(Sup) -> [{Id, P, T, case T of supervisor when is_pid(P) -> tree(P); _ -> [] end} || {Id, P, T, _} <- supervisor:which_children(Sup)].
"""
{us, {:ok, toks, _}} = :timer.tc(fn -> :erpc.call(target, :erl_scan, :string, [src]) end)
chunks = Enum.chunk_while(toks, [], fn {:dot, _} = d, acc -> {:cont, Enum.reverse([d | acc]), []}; tok, acc -> {:cont, [tok | acc]} end, fn [] -> {:cont, []}; a -> {:cont, Enum.reverse(a), []} end)
{us2, :ok} = :timer.tc(fn ->
  forms = for c <- chunks, do: (:erpc.call(target, :erl_parse, :parse_form, [c]) |> elem(1))
  {:ok, mod, bin} = :erpc.call(target, :compile, :forms, [forms, [:binary]])
  {:module, ^mod} = :erpc.call(target, :code, :load_binary, [mod, ~c"elide_agent_erl.erl", bin])
  :ok
end)
IO.puts("scan #{us / 1000} ms, parse+compile+load on target #{us2 / 1000} ms")
IO.inspect(:erpc.call(target, :elide_agent_erl, :ping, []), label: "agent ping")
IO.inspect(:erpc.call(target, :elide_agent_erl, :tree, [Target.Sup]) |> length(), label: "top-level children")
