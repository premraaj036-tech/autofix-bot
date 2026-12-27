class Greeter
  def greet( name )
    message = "Hello, " + name
    return message
  end
end

g = Greeter.new
puts g.greet( "World" )
