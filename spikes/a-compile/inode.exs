{:ok, _} = Toy.Counter.start_link([])
IO.inspect Toy.Counter.bump()
src = File.read!("lib/counter.ex") |> String.replace("{:v1, n + 1}", "{:v2, n + 1}")
File.write!("lib/counter.ex", src)
{us, res} = :timer.tc(fn -> IEx.Helpers.recompile() end)
IO.inspect {:compile_ms, us / 1000, res}
IO.inspect Toy.Counter.bump()
File.write!("lib/counter.ex", String.replace(src, "{:v2, n + 1}", "{:v3 n + 1}"))
{us, res} = :timer.tc(fn -> IEx.Helpers.recompile() end)
IO.inspect(res, label: :res); {st, diags} = {:x, []}
IO.inspect {:compile_ms, us / 1000, st, Enum.map(diags, &{&1.severity, &1.position, &1.file |> Path.basename()})}
IO.inspect Toy.Counter.bump()
