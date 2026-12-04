%% Runs on the project node. The core sends this file as source and compiles it there with
%% the node's own compiler, so it must build on every OTP release Beamarium supports.
%% Every function renders user terms to strings here, with a size limit, so the core never
%% holds a term it cannot decode and never copies an unbounded one. The core parses the
%% file form by form without the preprocessor, so it uses no macros or includes.
-module(beamarium_agent).

-export([info/0, procs/1, proc_detail/2]).

info() ->
    #{otp_release => list_to_binary(erlang:system_info(otp_release)),
      os_pid => list_to_integer(os:getpid())}.

%% The top `limit` processes by `sort`. Only the sort key is read for every process; the
%% names and current functions only for the rows returned.
procs(#{sort := Sort, limit := Limit}) ->
    Item = sort_item(Sort),
    %% Keeps only the top `Limit` while folding, so a node with a million processes costs
    %% memory for `Limit` entries, not a million.
    {Total, Top} = lists:foldl(
        fun(Pid, {N, Set}) ->
            case erlang:process_info(Pid, Item) of
                {Item, Value} -> {N + 1, keep_top({Value, Pid}, Set, Limit)};
                undefined -> {N, Set}
            end
        end,
        {0, gb_sets:empty()},
        erlang:processes()),
    Rows = [R || {_, Pid} <- lists:reverse(gb_sets:to_list(Top)), R <- [row(Pid)], R =/= gone],
    #{total => Total, rows => Rows}.

keep_top(_Entry, Set, 0) ->
    Set;
keep_top(Entry, Set, Limit) ->
    Added = gb_sets:add(Entry, Set),
    case gb_sets:size(Added) > Limit of
        true -> gb_sets:delete(gb_sets:smallest(Added), Added);
        false -> Added
    end.

sort_item(memory) -> memory;
sort_item(mailbox) -> message_queue_len;
sort_item(reductions) -> reductions.

row(Pid) ->
    case erlang:process_info(Pid, [registered_name, initial_call, current_function, memory,
                                   message_queue_len, reductions]) of
        undefined ->
            gone;
        Info ->
            #{pid => pid_text(Pid),
              name => name(Pid, Info),
              current => mfa_text(proplists:get_value(current_function, Info)),
              memory => proplists:get_value(memory, Info),
              mailbox => proplists:get_value(message_queue_len, Info),
              reductions => proplists:get_value(reductions, Info)}
    end.

%% `Limit` caps the rendered state in characters.
proc_detail(PidText, #{limit := Limit}) ->
    case parse_pid(PidText) of
        error ->
            {error, <<"not a process id">>};
        Pid ->
            Items = [registered_name, status, memory, message_queue_len, reductions,
                     current_function, initial_call, links, monitors],
            case erlang:process_info(Pid, Items) of
                undefined ->
                    {error, <<"the process has exited">>};
                Info ->
                    Get = fun(K) -> proplists:get_value(K, Info) end,
                    {State, Note} = state(Pid, Get(current_function), Limit),
                    {ok, #{pid => pid_text(Pid),
                           name => name(Pid, Info),
                           status => atom_to_binary(Get(status), utf8),
                           memory => Get(memory),
                           mailbox => Get(message_queue_len),
                           reductions => Get(reductions),
                           current => mfa_text(Get(current_function)),
                           initial_call => mfa_text(initial_call(Pid, Get(initial_call))),
                           links => pids_text(Get(links)),
                           monitors => pids_text([P || {process, P} <- Get(monitors)]),
                           state => State,
                           state_note => Note}}
            end
    end.

parse_pid(Text) when is_binary(Text) ->
    try list_to_pid(binary_to_list(Text)) of
        Pid when node(Pid) =:= node() -> Pid;
        _ -> error
    catch
        error:badarg -> error
    end.

%% Asks only a process that waits in an OTP behaviour loop. A system message sent to any
%% other process would sit in its mailbox for good.
state(Pid, {M, _, _}, Limit) when M =:= gen_server; M =:= gen_statem; M =:= gen_event ->
    try sys:get_state(Pid, 1000) of
        State -> render(State, Limit)
    catch
        exit:{timeout, _} -> {nil, <<"No answer within 1 s">>};
        _:_ -> {nil, <<"The process did not report a state">>}
    end;
state(_Pid, _Current, _Limit) ->
    {nil, <<"Not waiting in an OTP behaviour, so the state is not read">>}.

render(Term, Limit) ->
    Text = case erlang:module_loaded('Elixir.Kernel') of
        true ->
            'Elixir.Kernel':inspect(Term, [{limit, 50}, {printable_limit, Limit},
                                           {pretty, true}, {width, 60}]);
        false ->
            unicode:characters_to_binary(
                io_lib:format("~tP", [Term, 30], [{chars_limit, Limit}]))
    end,
    case string:length(Text) > Limit of
        true ->
            Cut = unicode:characters_to_binary(string:slice(Text, 0, Limit)),
            {Cut, iolist_to_binary(io_lib:format("Cut at ~b characters", [Limit]))};
        false ->
            {Text, nil}
    end.

name(Pid, Info) ->
    case proplists:get_value(registered_name, Info) of
        [] -> mfa_text(initial_call(Pid, proplists:get_value(initial_call, Info)));
        Name -> atom_text(Name)
    end.

%% proc_lib and Elixir record the real entry point in the dictionary, since every such
%% process starts in proc_lib:init_p/5.
initial_call(Pid, Default) ->
    case catch erlang:process_info(Pid, {dictionary, '$initial_call'}) of
        {{dictionary, '$initial_call'}, {M, F, A}} -> {M, F, A};
        _ -> Default
    end.

pids_text(Pids) ->
    [pid_text(P) || P <- lists:sublist(Pids, 100), is_pid(P)].

pid_text(Pid) -> list_to_binary(pid_to_list(Pid)).

mfa_text({M, F, A}) when is_atom(M), is_atom(F), is_integer(A) ->
    Sep = case is_elixir(M) of true -> <<".">>; false -> <<":">> end,
    iolist_to_binary([atom_text(M), Sep, atom_to_binary(F, utf8), $/, integer_to_binary(A)]);
mfa_text(_) ->
    <<"unknown">>.

atom_text(Atom) ->
    case atom_to_binary(Atom, utf8) of
        <<"Elixir.", Rest/binary>> -> Rest;
        Text -> Text
    end.

is_elixir(M) ->
    case atom_to_binary(M, utf8) of
        <<"Elixir.", _/binary>> -> true;
        _ -> false
    end.
