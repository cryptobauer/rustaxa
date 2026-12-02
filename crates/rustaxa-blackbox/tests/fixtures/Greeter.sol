pragma solidity 0.6.12;

contract Greeter {
    event MyEvent(uint256 val);
    string public greeting;

    constructor(string memory value) public {
        setGreeting(value);
    }

    function setGreeting(string memory value) public {
        greeting = value;
    }

    function greet() public view returns (string memory) {
        return greeting;
    }

    function fireEvent(uint256 val) public {
        emit MyEvent(val);
    }
}
