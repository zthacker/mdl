defmodule MDL.Test.Expected do
  @moduledoc false
  # What the binding must return for a result morphc writes as JSON, by
  # spec/api.md sections 1, 3 and 4 and the binding's Elixir forms (lib/mdl.ex),
  # worked out here apart from the binding's own conversion. JSON spells
  # bytes as hex and integers past 2^53 as decimal strings, so a value is
  # read by the type the bundle's catalog or set declares for it. The JSON
  # is held to those sections as it's read: a result's object has exactly
  # the keys they list, and an integer has its one spelling.

  # The largest integer JSON writes as a number (spec/api.md section 1).
  @max_safe 9_007_199_254_740_991

  @decoded_keys ~w(family native_id asset stand_in set def_version packet event_time booted samples record engineering)
  @encoded_keys ~w(family set def_version packet command payload metadata defaulted deprecated significance verifiers record)
  @sample_keys ~w(param value unit path index time_offset_ns quality)
  @decoded_command_keys ~w(family set def_version packet command arguments defaulted target link record)
  @encoded_telemetry_keys ~w(family set def_version packet native_id payload metadata record event_time booted)

  @doc "An `MDL.Decoded` from a decoded message's JSON."
  def decoded(json, bundle) do
    keys!(json, @decoded_keys)
    set = set!(bundle, json["set"])
    packet = Enum.find(set["packets"], &(&1["name"] == json["packet"]))
    types = field_types(packet["entries"], set, "")
    times = time_paths(packet["entries"], set, "")
    params = bundle["catalog"]["params"]

    %MDL.Decoded{
      family: json["family"],
      native_id: integer_or_text(json["native_id"]),
      asset: json["asset"],
      stand_in: json["stand_in"],
      set: json["set"],
      def_version: json["def_version"],
      packet: json["packet"],
      event_time: event_time(json["event_time"]),
      booted: json["booted"] && MDL.Test.Fixtures.nanos(json["booted"]),
      samples: Enum.map(json["samples"], &sample(&1, params, types)),
      record: record(json["record"], packet["entries"], set),
      engineering:
        Enum.map(json["engineering"], fn engineering ->
          %{"path" => path, "value" => value, "quality" => q} =
            keys!(engineering, ~w(path value quality))

          value =
            if q == "good" and MapSet.member?(times, normal(path)),
              do: MDL.Test.Fixtures.nanos(value),
              else: engineering(value, Map.fetch!(types, normal(path)))

          {path, value, quality(q)}
        end)
    }
  end

  @doc "An `MDL.Encoded` from an encoded command's JSON."
  def encoded(json, bundle) do
    keys!(json, @encoded_keys)
    set = set!(bundle, json["set"])
    packet = Enum.find(set["commands"], &(&1["name"] == json["packet"]))

    %MDL.Encoded{
      family: json["family"],
      set: json["set"],
      def_version: json["def_version"],
      packet: json["packet"],
      command: json["command"],
      # Hex for a JSON family too: its payload is the document's text.
      payload: Base.decode16!(json["payload"], case: :lower),
      metadata: Map.new(json["metadata"], fn {name, value} -> {name, integer_or_text(value)} end),
      defaulted: json["defaulted"],
      deprecated: json["deprecated"],
      # The IR's own values, as the bundle writes them (spec/api.md
      # section 3.2), which the result has to hold too.
      significance: same!(json["significance"], packet["significance"]),
      verifiers: same!(json["verifiers"], packet["verifiers"] || []),
      record: record(json["record"], packet["entries"], set)
    }
  end

  @doc """
  An `MDL.EncodedTelemetry` from an encoded telemetry packet's JSON
  (spec/api.md section 3.6): a ground event time has no time, as the packet
  isn't received yet.
  """
  def encoded_telemetry(json, bundle) do
    keys!(json, @encoded_telemetry_keys)
    set = set!(bundle, json["set"])
    packet = Enum.find(set["packets"], &(&1["name"] == json["packet"]))

    %MDL.EncodedTelemetry{
      family: json["family"],
      set: json["set"],
      def_version: json["def_version"],
      packet: json["packet"],
      native_id: integer_or_text(json["native_id"]),
      # Hex for a JSON family too: its payload is the document's text.
      payload: Base.decode16!(json["payload"], case: :lower),
      metadata: Map.new(json["metadata"], fn {name, value} -> {name, integer_or_text(value)} end),
      record: record(json["record"], packet["entries"], set),
      event_time: encoded_event_time(json["event_time"]),
      booted: json["booted"] && MDL.Test.Fixtures.nanos(json["booted"])
    }
  end

  defp encoded_event_time(%{"kind" => "ground"} = json) do
    %{"time" => nil} = keys!(json, ~w(kind time))
    {:ground, nil}
  end

  defp encoded_event_time(json), do: event_time(json)

  @doc """
  An `MDL.DecodedCommand` from a decoded command's JSON (spec/api.md
  section 3.5): each argument read by its type in the catalog.
  """
  def decoded_command(json, bundle) do
    keys!(json, @decoded_command_keys)
    set = set!(bundle, json["set"])
    packet = Enum.find(set["commands"], &(&1["name"] == json["packet"]))

    types =
      Map.new(
        bundle["catalog"]["commands"][json["command"]]["arguments"] || [],
        &{&1["name"], {&1["type"], list_depth(&1["list"])}}
      )

    %MDL.DecodedCommand{
      family: json["family"],
      set: json["set"],
      def_version: json["def_version"],
      packet: json["packet"],
      command: json["command"],
      arguments:
        Map.new(json["arguments"], fn {name, value} ->
          {name, argument(value, Map.fetch!(types, name))}
        end),
      defaulted: json["defaulted"],
      target: if(is_nil(json["target"]), do: nil, else: integer_or_text(json["target"])),
      link: link(json["link"], packet["entries"]),
      record: record(json["record"], packet["entries"], set)
    }
  end

  # Each link value read by the type of the field that holds it.
  defp link(json, entries) do
    Map.new(json, fn {name, value} ->
      %{"type" => type} = Enum.find(entries, &(&1["link"] == name))
      {name, raw(value, type)}
    end)
  end

  # How many levels of lists an argument takes: none for a single value,
  # one for a list, one more for each `each` (IR 2.5).
  defp list_depth(nil), do: 0
  defp list_depth(%{"each" => each}), do: 1 + list_depth(each)
  defp list_depth(_list), do: 1

  # A decoded argument's value by its type: a list argument's a list of
  # them, as many levels deep as its lists.
  defp argument(values, {type, depth}) when depth > 0,
    do: Enum.map(values, &argument(&1, {type, depth - 1}))

  defp argument(value, {type, 0}) when type in ["u64", "i64"], do: integer(value)
  defp argument(value, {"f64", 0}), do: float(value)
  defp argument(hex, {"bytes", 0}), do: Base.decode16!(hex, case: :lower)
  defp argument(value, {type, 0}) when type in ["bool", "str", "enum"], do: value
  defp argument(text, {"time", 0}), do: MDL.Test.Fixtures.nanos(text)

  @doc "An `MDL.Error` from an error's JSON."
  def error(json) do
    %MDL.Error{
      code: String.to_atom(json["code"]),
      message: json["message"],
      problems:
        Enum.map(json["problems"] || [], fn problem ->
          %MDL.Problem{
            code: String.to_atom(problem["code"]),
            message: problem["message"],
            path: problem["path"]
          }
        end)
    }
  end

  defp set!(bundle, name), do: Enum.find(bundle["sets"], &(&1["name"] == name))

  # An object of a result (spec/api.md section 3) has every key listed for
  # it, an absent value being null, and no others.
  # A result's value that is the IR's own (spec/api.md section 3.2): the
  # bundle's, a number equal whether it's written 2000 or 2000.0.
  defp same!(result, bundle) do
    if result != bundle do
      raise ArgumentError,
            "expected #{inspect(bundle)}, as the bundle writes it, got #{inspect(result)}"
    end

    result
  end

  defp keys!(json, keys) do
    given = json |> Map.keys() |> Enum.sort()

    if given != Enum.sort(keys) do
      raise ArgumentError, "expected the keys #{inspect(Enum.sort(keys))}, got #{inspect(given)}"
    end

    json
  end

  # Each field's and scalar element's type by its path, an array's indexes
  # written `[]` (`samples[]`, `cells[].volts`, `grid[][]` for an array of
  # arrays).
  defp field_types(entries, set, prefix) do
    Enum.reduce(entries, %{}, fn entry, types ->
      name = prefix <> (entry["name"] || "")

      case entry["kind"] do
        "field" ->
          Map.put(types, name, entry["type"])

        "checksum" ->
          Map.put(types, name, "uint")

        "struct" ->
          Map.merge(types, field_types(struct_entries(set, entry["struct"]), set, name <> "."))

        "array" ->
          Map.merge(types, element_types(entry["element"], set, name <> "[]"))

        kind when kind in ["padding", "align"] ->
          types
      end
    end)
  end

  # The types an array's elements hold at `path`: an array of arrays'
  # elements are arrays, each with an index of its own.
  defp element_types(element, set, path) do
    case element do
      %{"kind" => "scalar", "type" => type} ->
        %{path => type}

      %{"kind" => "struct", "name" => struct} ->
        field_types(struct_entries(set, struct), set, path <> ".")

      %{"kind" => "array", "element" => inner} ->
        element_types(inner, set, path <> "[]")
    end
  end

  # The paths of the fields and scalar elements with a `time` conversion
  # (IR 2.6), whose good engineering value is an instant: integer
  # nanoseconds in Elixir, whatever the field's own type.
  defp time_paths(entries, set, prefix) do
    Enum.reduce(entries, MapSet.new(), fn entry, paths ->
      name = prefix <> (entry["name"] || "")

      case entry do
        %{"kind" => "field", "conversion" => %{"kind" => "time"}} ->
          MapSet.put(paths, name)

        %{"kind" => "struct", "struct" => struct} ->
          MapSet.union(paths, time_paths(struct_entries(set, struct), set, name <> "."))

        %{"kind" => "array", "element" => element} ->
          MapSet.union(paths, element_time_paths(element, set, name <> "[]"))

        _ ->
          paths
      end
    end)
  end

  defp element_time_paths(element, set, path) do
    case element do
      %{"kind" => "scalar", "conversion" => %{"kind" => "time"}} ->
        MapSet.new([path])

      %{"kind" => "struct", "name" => struct} ->
        time_paths(struct_entries(set, struct), set, path <> ".")

      %{"kind" => "array", "element" => inner} ->
        element_time_paths(inner, set, path <> "[]")

      _ ->
        MapSet.new()
    end
  end

  defp struct_entries(set, name), do: set["types"][name]["entries"]

  defp normal(path), do: String.replace(path, ~r/\[\d+\]/, "[]")

  # A record (spec/api.md section 3.1): each present entry by name.
  defp record(json, entries, set) do
    Map.new(json, fn {name, value} ->
      entry = Enum.find(entries, &(&1["name"] == name))
      {name, entry_value(value, entry, set)}
    end)
  end

  defp entry_value(value, %{"kind" => "field", "type" => type}, _set), do: raw(value, type)
  defp entry_value(value, %{"kind" => "checksum"}, _set), do: raw(value, "uint")

  defp entry_value(value, %{"kind" => "struct", "struct" => struct}, set) do
    record(value, struct_entries(set, struct), set)
  end

  # An array's elements; a JSON array's null element, scalar, record or
  # array, is `nil`.
  defp entry_value(values, %{"kind" => "array", "element" => element}, set) do
    elements(values, element, set)
  end

  defp elements(values, element, set) do
    Enum.map(values, fn
      nil ->
        nil

      value ->
        case element do
          %{"kind" => "scalar", "type" => type} ->
            raw(value, type)

          %{"kind" => "struct", "name" => struct} ->
            record(value, struct_entries(set, struct), set)

          %{"kind" => "array", "element" => inner} ->
            elements(value, inner, set)
        end
    end)
  end

  # A raw value of a field's type; `nil` for a JSON array's null element.
  defp raw(nil, _type), do: nil
  defp raw(hex, "bytes"), do: Base.decode16!(hex, case: :lower)
  defp raw(value, type) when type in ["uint", "int"], do: integer(value)
  defp raw(value, "float"), do: float(value)
  defp raw(value, type) when type in ["bool", "string"], do: value

  # A sample (spec/api.md section 3.1). A good value has the param's type;
  # any other quality's is the raw value, of the field it came from. A
  # composite's value is its frame and members whatever its quality.
  defp sample(json, params, types) do
    keys!(json, @sample_keys)

    %MDL.Sample{
      param: json["param"],
      value: sample_value(json, params[json["param"]]["type"], types),
      unit: json["unit"],
      path: json["path"],
      index: json["index"],
      time_offset_ns: json["time_offset_ns"],
      quality: quality(json["quality"])
    }
  end

  defp sample_value(%{"value" => %{"frame" => _} = value}, _param_type, _types),
    do: composite(value)

  defp sample_value(%{"value" => value, "quality" => "good"}, param_type, _types),
    do: good(value, param_type)

  defp sample_value(%{"value" => value, "path" => path}, _param_type, types),
    do: raw(value, Map.fetch!(types, normal(path)))

  defp good(value, "f64"), do: float(value)
  defp good(value, type) when type in ["i64", "u64"], do: integer(value)
  defp good(hex, "bytes"), do: Base.decode16!(hex, case: :lower)
  defp good(value, type) when type in ["bool", "str", "enum"], do: value
  defp good(text, "time"), do: MDL.Test.Fixtures.nanos(text)

  # An engineering value (spec/api.md section 3.1): spelled as a sample's,
  # in the field's terms. A string is a state's name or text, but bytes for
  # a bytes field and an integer for an integer field without a state.
  defp engineering(%{"non_finite" => _} = value, _type), do: float(value)
  defp engineering(hex, "bytes") when is_binary(hex), do: Base.decode16!(hex, case: :lower)

  defp engineering(text, type) when is_binary(text) and type in ["uint", "int"] do
    if text =~ ~r/^-?\d+$/, do: integer(text), else: text
  end

  defp engineering(n, type) when is_integer(n) and type in ["uint", "int"], do: integer(n)

  defp engineering(value, _type), do: value

  defp composite(%{"frame" => frame} = value) do
    frame = frame |> String.downcase() |> String.to_atom()

    if Map.has_key?(value, "w") do
      %MDL.Quat{
        frame: frame,
        w: float(value["w"]),
        x: float(value["x"]),
        y: float(value["y"]),
        z: float(value["z"])
      }
    else
      %MDL.Vec3{frame: frame, x: float(value["x"]), y: float(value["y"]), z: float(value["z"])}
    end
  end

  defp event_time(%{"kind" => kind} = json) when kind in ["ground", "at"] do
    %{"time" => time} = keys!(json, ~w(kind time))
    {String.to_atom(kind), MDL.Test.Fixtures.nanos(time)}
  end

  defp event_time(%{"kind" => "since_boot"} = json) do
    %{"value" => value, "unit" => unit} = keys!(json, ~w(kind value unit))
    {:since_boot, integer(value), String.to_atom(unit)}
  end

  defp float(%{"non_finite" => "NaN"}), do: :nan
  defp float(%{"non_finite" => "inf"}), do: :infinity
  defp float(%{"non_finite" => "-inf"}), do: :neg_infinity
  defp float(x) when is_float(x), do: x

  # An integer's one JSON spelling (spec/api.md section 1): a number
  # within +-(2^53 - 1), and a decimal string past it.
  defp integer(n) when is_integer(n) and abs(n) <= @max_safe, do: n

  defp integer(digits) when is_binary(digits) do
    n = String.to_integer(digits)

    if abs(n) > @max_safe and Integer.to_string(n) == digits do
      n
    else
      raise ArgumentError, "#{inspect(digits)} isn't how JSON spells an integer"
    end
  end

  @doc """
  A native id or metadata value from JSON (spec/api.md section 1): an
  integer, or text, but a string in an integer's one decimal spelling
  within -2^63 to 2^64 - 1 is that integer.
  """
  def integer_or_text(n) when is_integer(n) and abs(n) <= @max_safe, do: n

  def integer_or_text(text) when is_binary(text) do
    if text =~ ~r/^(0|-?[1-9]\d*)$/ and
         String.to_integer(text) in -0x8000000000000000..0xFFFFFFFFFFFFFFFF do
      String.to_integer(text)
    else
      text
    end
  end

  defp quality(name), do: String.to_atom(name)

  @doc """
  A value with each float replaced by its 64 bits, so that === compares
  floats as spec/conformance.md section 2.2 does: before OTP 27, ===
  holds between 0.0 and -0.0. A struct keeps its module, so structs of two
  kinds still differ.
  """
  def exact(x) when is_float(x), do: {:float, <<x::float-64>>}
  def exact(%module{} = struct), do: {module, struct |> Map.from_struct() |> exact()}

  def exact(map) when is_map(map),
    do: Map.new(map, fn {key, value} -> {exact(key), exact(value)} end)

  def exact(list) when is_list(list), do: Enum.map(list, &exact/1)

  def exact(tuple) when is_tuple(tuple),
    do: tuple |> Tuple.to_list() |> exact() |> List.to_tuple()

  def exact(other), do: other
end
