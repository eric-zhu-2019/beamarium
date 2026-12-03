beam = "_build/dev/lib/jtoy/ebin/Elixir.Jtoy.Counter.beam"
{:ok, pid} = Jtoy.Counter.start_link([])
IO.inspect(Jtoy.Counter.bump(), label: "before")
src = File.read!("lib/counter.ex")
Process.sleep(1100)
File.write!("lib/counter.ex", String.replace(src, "{:v1, n + 1}", "{:v2 n + 1}"))
r0 = Mix.Task.rerun("compile", ["--return-errors"])
IO.inspect(elem(r0, 0), label: "plain rerun(compile) after sleep")
Mix.Task.reenable("compile.all")
for c <- Mix.Tasks.Compile.compilers(), do: Mix.Task.reenable("compile.#{c}")
res = try do Mix.Task.rerun("compile", ["--return-errors"]) catch k, e -> {:caught, k, e} end
IO.inspect(elem(res, 0), label: "rerun with subtasks reenabled")
IO.inspect({Process.alive?(pid), :code.is_loaded(Jtoy.Counter), File.exists?(beam)}, label: "alive, loaded, beam")
r = try do Jtoy.Counter.bump() catch k, e -> {:caught, k, e} end
IO.inspect(r, label: "bump after failed in-node compile", limit: 5)
IO.inspect(Process.alive?(pid), label: "genserver alive after bump")
File.write!("lib/counter.ex", src)
