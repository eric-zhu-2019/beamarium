beam = "_build/dev/lib/jtoy/ebin/Elixir.Jtoy.Counter.beam"
{:ok, pid} = Jtoy.Counter.start_link([])
IO.inspect(Jtoy.Counter.bump(), label: "before")
src = File.read!("lib/counter.ex")
# syntax error
File.write!("lib/counter.ex", String.replace(src, "{:v1, n + 1}", "{:v2 n + 1}"))
res = try do
  Mix.Task.rerun("compile", ["--return-errors"])
catch k, e -> {:caught, k, e}
end
IO.inspect(elem(res, 0), label: "rerun compile result")
IO.inspect({Process.alive?(pid), :code.is_loaded(Jtoy.Counter), File.exists?(beam)}, label: "syntax err: alive, loaded, beam")
r = try do Jtoy.Counter.bump() catch k, e -> {:caught, k, e} end
IO.inspect(r, label: "bump after syntax error")
IO.inspect(Process.alive?(pid), label: "genserver alive after bump")
File.write!("lib/counter.ex", src)
