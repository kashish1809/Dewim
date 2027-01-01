# On the path of the programs that Dewim runs. Any other module named dewim goes
# first, so this never takes the place of the user's own; else it is results.py.
import importlib.machinery, importlib.util, os, sys

here = os.path.dirname(os.path.abspath(__file__))
others = [p for p in sys.path if os.path.normcase(os.path.abspath(p)) != os.path.normcase(here)]
spec = importlib.machinery.PathFinder.find_spec("dewim", others)
if spec is None or spec.origin is None:  # nothing, or only a folder of that name
    spec = importlib.util.spec_from_file_location("dewim", os.path.join(here, "_dewim_results.py"))
module = sys.modules["dewim"] = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
